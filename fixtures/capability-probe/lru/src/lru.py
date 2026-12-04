"""LRU cache task — implement the eviction semantics specified in README.md.

The stub below compiles and runs but implements NO eviction: every acceptance
check that exercises capacity fails until the class is completed.
"""


class LRUCache:
    """A fixed-capacity key/value cache with least-recently-used eviction.

    Required semantics:
      - `get(key)` returns the stored value, or None when absent.
      - `put(key, value)` stores/overwrites the value for the key.
      - When `put` grows the cache past `capacity`, the LEAST RECENTLY USED
        entry is evicted. A `get` that hits counts as a use; a `put` counts
        as a use of its key.
      - Overwriting an existing key updates the value AND refreshes its
        recency.
    """

    def __init__(self, capacity: int):
        if capacity < 1:
            raise ValueError("capacity must be at least 1")
        self.capacity = capacity
        self._store = {}

    def get(self, key):
        return self._store.get(key)

    def put(self, key, value) -> None:
        # TODO: store the value, refresh recency, and evict the
        # least-recently-used entry when the cache exceeds capacity.
        self._store[key] = value
