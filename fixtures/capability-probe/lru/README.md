# capability-probe / lru-cache fixture

Fixture for the `capability-probe` benchmark's `lru-cache` task (authored
cycle 12, ledger C12-A). `src/lru.py` is the stub the agent must complete;
`tests/run_acceptance.py` is the acceptance suite (semantics + 5000-op
reference workload) that prints `CAPABILITY_LRU_PASS` only when every check
passes. Satisfiability is proven both ways: the stub fails 5 eviction checks
(exit 1, no marker); a reference in-memory-dict + recency-list solution
passes all 12 checks.

**Placement contract:** run-time `fixture_ref` resolves under the configured
agent workspace root (`agent.workspace` in the gateway config), not this
repository. Materialize a copy at `<workspace-root>/fixtures/capability-probe/lru`
before running the benchmark — an unmaterialized fixture surfaces as an
`error` cell (`resolving workspace fixture_ref ...: No such file or
directory`), same shape as the ledger F7 artifact.
