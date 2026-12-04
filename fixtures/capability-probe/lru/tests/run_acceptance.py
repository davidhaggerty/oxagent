"""Acceptance suite for the LRU cache task.

Run with: uv run --no-project python tests/run_acceptance.py
Prints CAPABILITY_LRU_PASS only when every check passes; any failure exits
non-zero without printing the pass marker.
"""

import sys

sys.dont_write_bytecode = True

sys.path.insert(0, "src")

from lru import LRUCache  # noqa: E402

failures = []


def check(name, condition, detail=""):
    if condition:
        print(f"ok: {name}")
    else:
        failures.append(f"{name}{': ' + detail if detail else ''}")
        print(f"FAIL: {name}{': ' + detail if detail else ''}")


def main() -> int:
    # 1. Basic store and fetch.
    cache = LRUCache(capacity=3)
    cache.put("a", 1)
    cache.put("b", 2)
    check("get stores values", cache.get("a") == 1 and cache.get("b") == 2)

    # 2. Misses return None.
    check("get unknown key returns None", cache.get("zzz") is None)

    # 3. Overwrite updates the value.
    cache.put("a", 10)
    check("put overwrites value", cache.get("a") == 10)

    # 4. Eviction respects capacity (oldest-written entry goes first).
    cache = LRUCache(capacity=2)
    cache.put("k1", 1)
    cache.put("k2", 2)
    cache.put("k3", 3)  # evicts k1
    check("capacity evicts the oldest write", cache.get("k1") is None)
    check("survivors keep values", cache.get("k2") == 2 and cache.get("k3") == 3)

    # 5. The LRU contract proper: a get HIT refreshes recency, so the plain
    # FIFO victim survives while the recently-read entry is evicted instead.
    cache = LRUCache(capacity=2)
    cache.put("first", 1)
    cache.put("second", 2)
    cache.get("first")  # first is now the most recently used
    cache.put("third", 3)  # must evict "second", not "first"
    check("get hit refreshes recency", cache.get("first") == 1)
    check("unaccessed entry is the eviction victim", cache.get("second") is None)

    # 6. A put on an existing key refreshes recency too.
    cache = LRUCache(capacity=2)
    cache.put("m1", 1)
    cache.put("m2", 2)
    cache.put("m1", 9)  # m1 refreshed; m2 is now least recent
    cache.put("m3", 3)  # must evict m2
    check("put refreshes recency", cache.get("m1") == 9)
    check("refreshed-put survives eviction", cache.get("m2") is None)

    # 7. Capacity 1 edge.
    cache = LRUCache(capacity=1)
    cache.put("only", 1)
    check("capacity-1 stores", cache.get("only") == 1)
    cache.put("next", 2)
    check("capacity-1 evicts", cache.get("only") is None and cache.get("next") == 2)

    # 8. Sustained mixed workload with an exact reference model.
    cache = LRUCache(capacity=5)
    model = {}  # key -> value; least-recent order tracked separately
    order = []

    def model_put(key, value):
        if key in order:
            order.remove(key)
        order.append(key)
        model[key] = value
        if len(order) > 5:
            order.pop(0)

    def model_get(key):
        if key in order:
            order.remove(key)
            order.append(key)
            return model[key]
        return None

    import random

    rng = random.Random(20260905)
    for step in range(5000):
        key = f"key{rng.randrange(8)}"
        if rng.random() < 0.6:
            value = step
            cache.put(key, value)
            model_put(key, value)
        else:
            got = cache.get(key)
            expected = model_get(key)
            if got != expected:
                failures.append(f"workload mismatch at step {step}: {key}")
                break
    else:
        check("5000-op mixed workload matches reference model", True)

    if failures:
        print(f"{len(failures)} check(s) failed")
        return 1
    print("CAPABILITY_LRU_PASS")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
