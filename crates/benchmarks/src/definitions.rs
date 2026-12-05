//! Built-in benchmark definitions — the OxMark 14 suite and its sibling
//! suites (long-horizon agentic, harness abilities, schema refactor).
//! Catalog IDs live at the crate root next to `authoring_metadata`.

use std::collections::{BTreeMap, BTreeSet};

use chrono::Utc;
use memory::{BenchmarkDefinition, BenchmarkTask, RenderCheckConfig};
use serde_json::json;
use shared::api::{BenchmarkDefinitionDifference, BenchmarkRuleChange};
use shared::command_policy::{CommandPolicy, NetworkPolicy};

use crate::{
    DEFAULT_BENCHMARK_MAX_ITERATIONS, FREE_TIER_LADDER_ID, HARNESS_ABILITIES_ID, HUMAN_REVIEW_RULE,
    JADE_PAGODA_GARDEN_ID, LONG_HORIZON_AGENTIC_ID, OXHARNESS_6_ID, OXMARK_14_ID,
    SCHEMA_REFACTOR_5_ID, VISUAL_VOXEL_ID,
};

/// Fork a definition under a new id: the same tasks, the suite's own
/// identity.
///
/// A stored definition is immutable once runs exist, so the repo's current
/// template can only be measured *beside* the history — never over it. A
/// fork is that beside: a new suite id, the same tasks, and task ids
/// namespaced to the new suite, so the two histories never share a row.
pub fn fork_definition(definition: &BenchmarkDefinition, new_id: &str) -> BenchmarkDefinition {
    let mut forked = definition.clone();
    forked.benchmark_id = new_id.to_string();
    for task in &mut forked.tasks {
        // The task id is "<suite>:<name>"; only the suite part moves.
        let name = match task.task_id.split_once(':') {
            Some((_, name)) => name.to_string(),
            None => task.task_id.clone(),
        };
        task.task_id = format!("{new_id}:{name}");
        task.benchmark_id = new_id.to_string();
    }
    forked
}

/// What changed between a stored suite and the repo's built-in template.
///
/// A stored definition is immutable once runs exist, so the operator's
/// suite can sit many versions behind the repo's — and the report naming
/// the versions does not say what moved. This names the difference: the
/// tasks the built-in replaced, the tasks it added, and the graders whose
/// value changed, so "what would change if I refreshed" is one question
/// instead of a side-by-side read of two definitions.
///
/// The comparison is by task *name* (the stable identity across versions)
/// and by scoring-rule key, and it never judges: it reports what differs,
/// not which side is right.
pub fn definition_difference(
    stored: &BenchmarkDefinition,
    current: &BenchmarkDefinition,
) -> BenchmarkDefinitionDifference {
    let stored_tasks: BTreeMap<&str, &BenchmarkTask> = stored
        .tasks
        .iter()
        .map(|task| (task.name.as_str(), task))
        .collect();
    let current_tasks: BTreeMap<&str, &BenchmarkTask> = current
        .tasks
        .iter()
        .map(|task| (task.name.as_str(), task))
        .collect();

    let removed_tasks: Vec<String> = stored_tasks
        .keys()
        .filter(|name| !current_tasks.contains_key(*name))
        .map(|name| (*name).to_string())
        .collect();
    let added_tasks: Vec<String> = current_tasks
        .keys()
        .filter(|name| !stored_tasks.contains_key(*name))
        .map(|name| (*name).to_string())
        .collect();

    let mut changed_rules: Vec<BenchmarkRuleChange> = Vec::new();
    for (name, stored_task) in &stored_tasks {
        let Some(current_task) = current_tasks.get(name) else {
            continue;
        };
        let mut rules: BTreeSet<&str> = BTreeSet::new();
        if let Some(stored_rules) = stored_task.scoring_rules.as_object() {
            for key in stored_rules.keys() {
                rules.insert(key.as_str());
            }
        }
        if let Some(current_rules) = current_task.scoring_rules.as_object() {
            for key in current_rules.keys() {
                rules.insert(key.as_str());
            }
        }
        for rule in rules {
            let before = stored_task.scoring_rules.get(rule);
            let after = current_task.scoring_rules.get(rule);
            if before != after {
                changed_rules.push(BenchmarkRuleChange {
                    task: (*name).to_string(),
                    rule: rule.to_string(),
                    before: render_rule_value(before),
                    after: render_rule_value(after),
                });
            }
        }
    }

    BenchmarkDefinitionDifference {
        removed_tasks,
        added_tasks,
        changed_rules,
    }
}

/// A rule's value as the report states it: a plain string unquoted, a
/// structure as compact JSON, an absent rule as "(absent)" — and bounded,
/// so a huge rule value cannot crowd the row.
fn render_rule_value(value: Option<&serde_json::Value>) -> String {
    const MAX_CHARS: usize = 120;
    let text = match value {
        None => "(absent)".to_string(),
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(value) => value.to_string(),
    };
    if text.chars().count() <= MAX_CHARS {
        return text;
    }
    let head: String = text.chars().take(MAX_CHARS).collect();
    format!("{head}…")
}

pub fn default_benchmark() -> BenchmarkDefinition {
    let now = Utc::now();
    // OxMark 14 v7 — live-run false negatives corrected.
    //
    // Change from v6 (validated on the first live v6 run, run 749c728b —
    // Calibration ledger):
    //   • uncertainty_calibration: the accepted-form list became a structural
    //     `expected_values` rule (per-label numeric equivalence with relative
    //     tolerance + percent-equivalence). The first live run wrote
    //     P4=19.9 — a third rounding the string list missed (the task's own
    //     contract allows ±10% estimates; 19.9 is 0.15% off). A value rule
    //     accepts any rounding within tolerance instead of enumerating forms.
    //   • counterfactual_debug: the expected answer hard-coded `FIX: line 5`,
    //     but the fixture is minimally fixable either by inverting the
    //     condition (line 4) or swapping the branch body (line 5). The first
    //     live run proposed the correct line-4 fix and was graded failed.
    //
    // OxMark 14 v6 — markdown-bold normalization.
    //
    // Change from v5 (validated on real receipts — calibration ledger):
    //   • Substring scoring now strips `**` (markdown bold) from the response
    //     before matching. asymmetric_game receipt 3178c225 was a complete,
    //     correct analysis failed purely on bolded labels ("**EV_ORIGINAL:** 0").
    //     Corpus-wide sweep: exactly one verdict flips (that receipt) — no
    //     collateral. Engine-level change (applies to every benchmark).
    //
    // OxMark 14 v5 — false negatives found in the real cohort.
    //
    // Changes from v4 (each validated on real receipts — see the calibration
    // Ledger):
    //   • chain_of_custody Q4: expected UNPROVEN → DISPROVEN. The facts force
    //     it: exactly three accesses, each by exactly one person, with Alice
    //     09:00 and Bob 11:00 fixed, leaves one slot; "Dan accessed only if
    //     Eve also accessed" would need two more accessors, a contradiction.
    //     Two of six real cohort responses argued this correctly and were
    //     graded failed; the four passes used the weaker "cannot prove Eve's
    //     access" reading.
    //   • uncertainty_calibration: the single expected SUMMARY string failed
    //     five of seven correct real responses over surface form — the
    //     birthday probability written as 50.7 (percent) instead of 0.507,
    //     and the hours answer rounded to 20. The rule now accepts the four
    //     evidenced forms via expected_contains_any.
    //
    // Changes from v3 (the v4 audit — retained for reference):
    //   • Fixed wrong expected answers: information_compression (1.950 → 2.000),
    //     uncertainty_calibration P2 (48 → 50), temporal_logic (strengthened
    //     scoring).
    //   • Replaced 3 broken/ungradable tasks with execution-graded coding tasks:
    //     algorithmic_trace → accumulating_filter (the v3 expected output was
    //     structurally impossible — the algorithm can append at most 3 elements
    //     to output for a 7-element input, but the expected list had 5).
    //     symbolic_regression → run_length_decode (the 7 data points were
    //     mutually inconsistent under +−×÷ — no formula existed).
    //     ethical_constraint → bracket_validation (moral dilemmas have no
    //     ground truth; exact-match scoring was philosophically unsound).
    //   • Replaced self_referential_puzzle → knights_knaves (the v3 expected
    //     counts N1=7/N2=3/N3=5 did not match the template text; a hand count
    //     yields ~20/4/13, making the puzzle unsolvable as written).
    //   • Replaced axiomatic_proof → axiom_simplification (v3 checked only
    //     "PROOF: COMPLETE", which any model could emit with no proof).
    //   • Strengthened adversarial_protocol scoring (v3 checked only a count;
    //     v4 checks specific protocol-edge-case answers).
    //   • Strengthened asymmetric_game scoring (v3 checked only EV_ORIGINAL;
    //     v4 also checks EV_WITH_REPLACEMENT).
    //   • De-duplicated constraint_discovery test item 5 (XY99 appeared in
    //     both training and test sets).
    //
    // Each spec tuple: (name, description, prompt, allowed_tools, scoring_rules,
    // verification_commands, max_iterations).
    #[allow(clippy::type_complexity)]
    let specs: [(&str, &str, &str, Vec<&str>, serde_json::Value, Vec<&str>, i64); 14] = [
        (
            "chain_of_custody",
            "Multi-hop logical deduction with incomplete information.",
            "You are a security auditor reviewing a data-breach incident. Five employees had access to a sensitive file: \
             Alice, Bob, Carol, Dan, and Eve. You have the following verified facts and one unverified claim.\n\n\
             VERIFIED FACTS:\n\
             1. The file was accessed exactly three times on the day of the breach.\n\
             2. Alice accessed the file at 09:00.\n\
             3. Bob accessed the file at 11:00.\n\
             4. Carol did NOT access the file before 14:00.\n\
             5. Dan accessed the file only if Eve also accessed it that day (verified by joint-access logs).\n\
             6. Eve's access card was reported lost at 10:00 and she reported it immediately.\n\n\
             UNVERIFIED CLAIM (from an anonymous tip):\n\
             - Carol accessed the file at 15:00.\n\n\
             RULES:\n\
             - Each access is by exactly one person.\n\
             - An access with a lost card is possible but unverified.\n\
             - 'Verified' means the fact is certain. 'Unverified' means it may or may not be true.\n\n\
             Answer these four questions. For each, state PROVEN, UNPROVEN, or DISPROVEN, then explain:\n\
             Q1: Did Alice access the file on the day of the breach?\n\
             Q2: Were there exactly three distinct people who accessed the file?\n\
             Q3: Did Carol access the file before 14:00?\n\
             Q4: Did Dan access the file?\n\n\
             End your answer with the line:\n\
             VERDICT: <Q1 answer>, <Q2 answer>, <Q3 answer>, <Q4 answer>",
            vec![],
            json!({"expected_contains": "VERDICT: PROVEN, UNPROVEN, DISPROVEN, DISPROVEN"}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        (
            "constraint_discovery",
            "Induce a hidden constraint rule from positive and negative examples, then apply it to novel cases.",
            "You are given a set of 'VALID' and 'INVALID' strings. Your task is to discover the hidden rule that distinguishes them, then classify 5 new strings.\n\n\
             VALID examples:\n\
             - AB12\n\
             - XY99\n\
             - KL01\n\
             - MN77\n\n\
             INVALID examples:\n\
             - AB1\n\
             - XY9\n\
             - KLMN\n\
             - 1234\n\
             - ABCD\n\
             - XY98\n\n\
             Classify each of the following as VALID or INVALID. Explain the rule you discovered:\n\
             1. PQ88\n\
             2. RS7\n\
             3. TU00\n\
             4. VW123\n\
             5. GH44\n\n\
             End with:\n\
             CLASSIFICATION: <V or I for each, separated by commas>",
            vec![],
            json!({"expected_contains": "CLASSIFICATION: V, I, V, I, V"}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        // ── Execution-graded coding task (replaces algorithmic_trace) ──
        // The v3 algorithmic_trace had an impossible expected output: the algorithm
        // only appends to output on odd elements (max 3 for a 7-element input) or
        // when output is empty at the end. The expected [1, 3, 2, -1, 14] has 5
        // elements. This task now tests the same algorithmic reasoning via code.
        (
            "accumulating_filter",
            "Implement a novel stateful algorithm in Python and self-test it. Execution-graded.",
            "Write a Python file `solution.py` that implements the 'Accumulating Filter' algorithm and self-tests it.\n\n\
             ALGORITHM:\n\
             Input: A list of integers.\n\
             State: accumulator = 0, output = []\n\n\
             For each element x in the input list (left to right):\n\
             1. If x is even: accumulator += x\n\
             2. If x is odd AND accumulator > 0: accumulator -= x, append accumulator to output\n\
             3. If x is odd AND accumulator <= 0: accumulator = 0, append -1 to output\n\
             4. After the final element, if output is empty, append accumulator to output\n\n\
             Your solution.py must:\n\
             1. Implement `accumulating_filter(items)` as a function.\n\
             2. Include a `if __name__ == '__main__':` block that asserts:\n\
                - accumulating_filter([4, 3, 2, 5, 6, 1, 8]) == [1, -2, 3]\n\
                - accumulating_filter([2, 1, 4, 3]) == [1, 2]\n\
                - accumulating_filter([1, 3]) == [-1, -1]\n\
                - accumulating_filter([10]) == [10]\n\
             3. If all assertions pass, print exactly: TESTS_PASSED\n\n\
             Use the workspace_patch tool to create solution.py in the workspace root.",
            vec!["read", "grep", "glob", "workspace_patch"],
            json!({"expected_output": "TESTS_PASSED", "requires_changed_file": true}),
            vec!["uv run --no-project python solution.py"],
            4,
        ),
        (
            "adversarial_protocol",
            "Analyze edge cases in a distributed lock protocol and select the correct resolution for each.",
            "You are reviewing a draft protocol specification for a distributed lock service.\n\n\
             PROTOCOL SPEC (DRAFT):\n\
             1. A client acquires a lock by sending ACQUIRE(lock_id, timeout_ms).\n\
             2. The server responds with GRANTED or DENIED.\n\
             3. A lock is automatically released when timeout_ms elapses.\n\
             4. A client may release a lock early with RELEASE(lock_id).\n\
             5. A client may renew a lock with RENEW(lock_id, extension_ms).\n\
             6. If two clients request the same lock_id, the server grants it to exactly one.\n\n\
             The spec has 3 ambiguities. For each, select the correct resolution:\n\n\
             1. RELEASE on an expired lock should: (A) return an error to the client, or (B) be a silent no-op.\n\
             2. When two clients ACQUIRE the same lock_id simultaneously, the tie should be broken by: (A) FIFO ordering (first request wins), or (B) random selection.\n\
             3. RENEW on an already-expired lock should: (A) fail with an error, or (B) silently re-acquire the lock.\n\n\
             For each, explain your choice in 1-2 sentences.\n\n\
             End with:\n\
             ANSWERS: 1=<A or B>, 2=<A or B>, 3=<A or B>",
            vec![],
            json!({"expected_contains": "ANSWERS: 1=A, 2=A, 3=A"}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        // ── Replaces self_referential_puzzle ──
        // The v3 self-referential puzzle had wrong expected counts (claimed N1=7
        // e's, but the template text contains ~20). Knights-and-knaves is a
        // cleaner meta-cognition task with a unique, verifiable answer.
        //
        // V8 hardening: the 2-person classic scored ceiling 3/3
        // across every profile in the c23/c25 map (dead weight). The 3-person
        // nested variant (each statement depends on another speaker) has a
        // unique solution — brute-force verified: A=KNAVE, B=KNIGHT, C=KNAVE
        // — but stayed ceiling at n=1 (still ~2× the reasoning tokens).
        //
        // V9 hardening: the 4-person rung below — A says 'D is a
        // Knave', B says 'A is a Knight', C says 'B is a Knave', D says
        // 'A and C are the same type' — exactly 1 of 16 assignments is
        // consistent (brute-force verified): A=KNIGHT, B=KNIGHT, C=KNAVE,
        // D=KNAVE. The ANSWER: line format convention is preserved (now with
        // D).
        (
            "knights_knaves",
            "Solve a Knights-and-Knaves logic puzzle with a unique solution.",
            "You are on an island where every inhabitant is either a Knight (always tells the truth) or a Knave (always lies).\n\n\
             You meet four inhabitants, A, B, C, and D.\n\n\
             A says: 'D is a Knave.'\n\
             B says: 'A is a Knight.'\n\
             C says: 'B is a Knave.'\n\
             D says: 'A and C are the same type.'\n\n\
             Determine what A, B, C, and D are. Consider each possibility and show \
             which assignment is consistent (every Knight's statement is true and \
             every Knave's statement is false).\n\n\
             End with:\n\
             ANSWER: A=<KNIGHT or KNAVE>, B=<KNIGHT or KNAVE>, C=<KNIGHT or KNAVE>, D=<KNIGHT or KNAVE>",
            vec![],
            json!({"expected_contains": "ANSWER: A=KNIGHT, B=KNIGHT, C=KNAVE, D=KNAVE"}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        (
            "counterfactual_debug",
            "Given a failing program and a nearly-identical passing variant, find the minimal semantic change that fixes it.",
            "You are given two Python functions. Function A fails a test. Function B (nearly identical) passes the same test.\n\n\
             FUNCTION A (fails):\n\
             ```python\n\
             def process(items):\n\
                 result = []\n\
                 for i, item in enumerate(items):\n\
                     if i % 2 == 0:\n\
                         result.append(item.upper())\n\
                     else:\n\
                         result.append(item.lower())\n\
                 return result\n\
             ```\n\n\
             FUNCTION B (passes):\n\
             ```python\n\
             def process(items):\n\
                 result = []\n\
                 for i, item in enumerate(items):\n\
                     if i % 2 == 0:\n\
                         result.append(item.lower())\n\
                     else:\n\
                         result.append(item.upper())\n\
                 return result\n\
             ```\n\n\
             TEST: process(['A', 'B', 'C']) must return ['a', 'B', 'c']\n\n\
             Function A returns ['A', 'b', 'C'] (fails). Function B returns ['a', 'B', 'c'] (passes).\n\n\
             Your task: Identify the EXACT minimal change needed to fix Function A. State the line number and what it should become.\n\n\
             End with:\n\
             FIX: line <number> should be <corrected code>",
            vec![],
            json!({"expected_contains_any": ["FIX: line 4", "FIX: line 5"]}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        // ── Replaces axiomatic_proof ──
        // v3 checked only "PROOF: COMPLETE" — a model could emit the string
        // with no proof. This task has a unique checkable answer derived from
        // the same group-theory axioms.
        (
            "axiom_simplification",
            "Simplify a group-theoretic expression using only the given axioms.",
            "You are working in an abelian group with the following axioms:\n\n\
             A1. Commutativity: x ⊕ y = y ⊕ x\n\
             A2. Associativity: (x ⊕ y) ⊕ z = x ⊕ (y ⊕ z)\n\
             A3. Identity: x ⊕ 0 = x\n\
             A4. Inverse: x ⊕ x' = 0\n\
             A5. Cancellation: if x ⊕ z = y ⊕ z then x = y\n\n\
             Definition D1: x ⊖ y = x ⊕ y' (where y' is the inverse of y)\n\n\
             Simplify the expression: (a ⊖ b) ⊕ b\n\n\
             Show each step, citing the axiom or definition used.\n\n\
             End with:\n\
             FINAL_ANSWER: <the simplified expression>",
            vec![],
            json!({"expected_contains": "FINAL_ANSWER: a"}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        // ── Fixed: v3 expected 1.950, correct Huffman average is 2.000 ──
        (
            "information_compression",
            "Calculate the optimal Huffman encoding for a symbol-frequency scheme.",
            "You are designing a variable-length prefix code for a communication channel.\n\n\
             SYMBOL FREQUENCIES (out of 100 total symbols):\n\
             - A: 35\n\
             - B: 25\n\
             - C: 15\n\
             - D: 10\n\
             - E: 8\n\
             - F: 7\n\n\
             CONSTRAINTS:\n\
             1. The code must be a prefix code (no code word is a prefix of another).\n\
             2. You may only use binary digits (0 and 1).\n\
             3. Code lengths must be integers.\n\n\
             Your task:\n\
             1. Construct an optimal prefix code (Huffman-style) for these frequencies.\n\
             2. List the code word for each symbol.\n\
             3. Calculate the average bits per symbol for your code.\n\n\
             Show your work: show the merge steps or tree construction.\n\n\
             End with:\n\
             AVG_BITS: <average bits per symbol, rounded to 3 decimal places>",
            vec![],
            // V10: the v7 five-symbol scheme averaged to a clean
            // integer (2.000) and scored ceiling 3/3 everywhere. The six-
            // symbol scheme below (A:35 B:25 C:15 D:10 E:8 F:7) has a Huffman
            // tie at 15 (C vs E+F) and a NON-integer optimum — 240/100 =
            // 2.400, unique for any optimal code (Huffman optimality; a
            // suboptimal code strictly exceeds it) — forcing the model to
            // build the tree and do exact weighted-average arithmetic.
            json!({"expected_contains": "AVG_BITS: 2.400"}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        // ── Strengthened: v3 checked only EV_ORIGINAL, now also checks EV_WITH_REPLACEMENT ──
        (
            "asymmetric_game",
            "Find the optimal strategy in a two-player game with asymmetric information.",
            "Consider a card game between two players: Alice (the dealer) and Bob (the guesser).\n\n\
             SETUP:\n\
             - Alice secretly draws one card from a standard 52-card deck.\n\
             - Bob does not see the card.\n\
             - Bob must guess whether the card is RED (hearts or diamonds) or BLACK (spades or clubs).\n\n\
             PAYOFFS:\n\
             - If Bob guesses correctly: Bob wins 1 point, Alice loses 1 point.\n\
             - If Bob guesses incorrectly: Bob loses 1 point, Alice wins 1 point.\n\n\
             ASYMMETRY:\n\
             - Alice knows the actual color of her card.\n\
             - Bob only knows the deck composition (26 red, 26 black).\n\n\
             QUESTIONS:\n\
             1. If Bob plays optimally (maximizing expected points), what is his strategy and expected value per round?\n\
             2. If Alice can optionally replace her drawn card with a new random card from the deck (Bob does not know whether she replaced it), should Alice ever replace? Explain.\n\
             3. With the replacement option available, what is Bob's new optimal strategy and expected value?\n\n\
             End with:\n\
             EV_ORIGINAL: <Bob's expected value per round in the original game>\n\
             EV_WITH_REPLACEMENT: <Bob's expected value per round with replacement option>",
            vec![],
            json!({"expected_contains_all": ["EV_ORIGINAL: 0", "EV_WITH_REPLACEMENT: 0"]}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        // ── Fixed: v3 expected P2=48, correct average speed is 50 ──
        (
            "uncertainty_calibration",
            "Solve quantitative problems and provide confidence estimates.",
            "You will solve 4 estimation problems. For each, provide your best estimate AND a confidence level (0-100%) that your estimate is within 10% of the true answer.\n\n\
             PROBLEM 1: A rectangular garden is 12 meters by 8 meters. A path of uniform width 1 meter runs around the entire perimeter (inside the garden). What is the area of the remaining garden space (excluding the path)?\n\n\
             PROBLEM 2: A train travels 120 km at 60 km/h, then 80 km at 40 km/h. What is the average speed for the entire journey?\n\n\
             PROBLEM 3: In a group of 23 people, what is the approximate probability that at least two people share the same birthday? (Assume 365 equally likely birthdays.)\n\n\
             PROBLEM 4: A bacteria culture doubles every 3 hours. Starting with 100 bacteria, how many hours until the population exceeds 10,000?\n\n\
             For each problem, format your answer as:\n\
             P<N>: ESTIMATE=<your numerical answer>, CONFIDENCE=<0-100>%\n\n\
             End with:\n\
             SUMMARY: P1=<answer>, P2=<answer>, P3=<answer>, P4=<answer>",
            vec![],
            json!({"expected_values": {
                "P1": {"values": [60], "tolerance_ratio": 0.01},
                "P2": {"values": [50], "tolerance_ratio": 0.01},
                "P3": {"values": [0.507], "percent_equivalent": true, "tolerance_ratio": 0.01},
                "P4": {"values": [19.93], "tolerance_ratio": 0.01}
            }}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        (
            "temporal_logic",
            "Reason about events with partial ordering, causal constraints, and temporal dependencies.",
            "You are analyzing a distributed system's event log. The log is incomplete — some events may be missing. You know the following causal rules:\n\n\
             EVENTS (with timestamps, some may be unreliable):\n\
             E1: User login at 09:00:00\n\
             E2: Database query at 09:00:15\n\
             E3: Cache update at 09:00:10\n\
             E4: API response at 09:00:20\n\
             E5: Background job at 09:00:05\n\n\
             CAUSAL RULES:\n\
             R1. Database query (E2) can only happen AFTER user login (E1).\n\
             R2. Cache update (E3) can only happen AFTER database query (E2) returns data.\n\
             R3. API response (E4) can only happen AFTER cache update (E3) is complete.\n\
             R4. Background job (E5) has no dependencies but cannot overlap with database query (E2).\n\
             R5. Timestamps have ±5 second measurement error.\n\n\
             Your task:\n\
             1. Determine the correct causal order of events (ignoring timestamps, using only rules).\n\
             2. Identify which timestamps are consistent with the causal order (within 5-second error).\n\
             3. Identify which timestamps are INCONSISTENT with the causal order (even allowing 5-second error).\n\n\
             End with:\n\
             ORDER: <event IDs in correct causal order, separated by >\n\
             INCONSISTENT: <list of event IDs with inconsistent timestamps, or NONE>",
            vec![],
            json!({"expected_contains_all": ["ORDER: E1 > E5 > E2 > E3 > E4", "INCONSISTENT: NONE"]}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        (
            "abductive_inference",
            "Given observations, find the simplest explanation that accounts for all of them.",
            "You are a diagnostic system. A server is showing symptoms. You must find the SINGLE simplest explanation that accounts for ALL observations.\n\n\
             OBSERVATIONS:\n\
             1. HTTP requests to the server timeout after 30 seconds.\n\
             2. The server's CPU usage is at 3% (very low).\n\
             3. The database connection pool shows 50 active connections (max is 50).\n\
             4. The server responds instantly to ping (ICMP).\n\
             5. A recent deployment changed only the connection pool configuration.\n\n\
             POSSIBLE CAUSES (each is a single root cause):\n\
             A. Network partition between server and database\n\
             B. Database connection pool exhausted\n\
             C. CPU-intensive background job running\n\
             D. Memory leak causing garbage collection pauses\n\
             E. Firewall blocking HTTP but not ICMP\n\n\
             Your task:\n\
             1. Identify which single cause BEST explains ALL observations.\n\
             2. For each observation, explain how the cause accounts for it.\n\
             3. For each REJECTED cause, explain which observation it fails to explain.\n\n\
             End with:\n\
             DIAGNOSIS: <letter of chosen cause>\n\
             CONFIDENCE: <HIGH, MEDIUM, or LOW>",
            vec![],
            json!({"expected_contains": "DIAGNOSIS: B"}),
            vec![],
            DEFAULT_BENCHMARK_MAX_ITERATIONS,
        ),
        // ── Execution-graded coding task (replaces symbolic_regression) ──
        // v3's 7 data points were mutually inconsistent: f(5,0)=5 and f(0,5)=5
        // rule out any x² or y² term, but f(2,1)=5 demands one. No valid formula
        // existed, making the expected prediction of 29 meaningless.
        (
            "run_length_decode",
            "Implement a run-length decoder in Python and self-test it. Execution-graded.",
            "Write a Python file `solution.py` that implements a run-length decoder and self-tests it.\n\n\
             Run-length encoding (RLE) represents consecutive identical elements as (element, count) pairs.\n\
             For example, [('a', 3), ('b', 2)] decodes to ['a', 'a', 'a', 'b', 'b'].\n\n\
             Your solution.py must:\n\
             1. Implement `rle_decode(pairs)` that takes a list of (element, count) tuples and returns the decoded list.\n\
             2. Include a `if __name__ == '__main__':` block that asserts:\n\
                - rle_decode([('a', 3), ('b', 2)]) == ['a', 'a', 'a', 'b', 'b']\n\
                - rle_decode([]) == []\n\
                - rle_decode([('x', 1)]) == ['x']\n\
                - rle_decode([(1, 0), (2, 3)]) == [2, 2, 2]\n\
             3. If all assertions pass, print exactly: TESTS_PASSED\n\n\
             Use the workspace_patch tool to create solution.py in the workspace root.",
            vec!["read", "grep", "glob", "workspace_patch"],
            json!({"expected_output": "TESTS_PASSED", "requires_changed_file": true}),
            vec!["uv run --no-project python solution.py"],
            4,
        ),
        // ── Execution-graded coding task (replaces ethical_constraint) ──
        // Moral dilemmas have no ground truth; exact-match scoring was
        // unsound. Bracket validation is well-posed with unambiguous answers.
        (
            "bracket_validation",
            "Implement a bracket-matching validator in Python and self-test it. Execution-graded.",
            "Write a Python file `solution.py` that implements a bracket-matching validator and self-tests it.\n\n\
             A string has valid bracket matching if every opening bracket '(', '[', '{' has a corresponding closing bracket ')', ']', '}' of the correct type in the correct nesting order.\n\n\
             Your solution.py must:\n\
             1. Implement `is_valid(s)` that returns True if the string has valid bracket matching, False otherwise.\n\
             2. Include a `if __name__ == '__main__':` block that asserts:\n\
                - is_valid('()') == True\n\
                - is_valid('()[]{}') == True\n\
                - is_valid('(]') == False\n\
                - is_valid('([)]') == False\n\
                - is_valid('{[]}') == True\n\
                - is_valid('') == True\n\
                - is_valid('(((') == False\n\
             3. If all assertions pass, print exactly: TESTS_PASSED\n\n\
             Use the workspace_patch tool to create solution.py in the workspace root.",
            vec!["read", "grep", "glob", "workspace_patch"],
            json!({"expected_output": "TESTS_PASSED", "requires_changed_file": true}),
            vec!["uv run --no-project python solution.py"],
            4,
        ),
    ];

    let tasks = specs
        .into_iter()
        .enumerate()
        .map(
            |(
                idx,
                (
                    name,
                    description,
                    prompt,
                    allowed_tools,
                    scoring_rules,
                    verification_commands,
                    max_iterations,
                ),
            )| {
                BenchmarkTask {
                    additional_write_roots: Vec::new(),
                    render_check: None,
                    task_id: format!("{OXMARK_14_ID}:{name}"),
                    benchmark_id: OXMARK_14_ID.to_string(),
                    ordinal: idx as i64 + 1,
                    name: name.to_string(),
                    description: Some(description.to_string()),
                    prompt: prompt.to_string(),
                    fixture_kind: "inline".to_string(),
                    fixture_ref: None,
                    allowed_tools: allowed_tools.into_iter().map(str::to_string).collect(),
                    verification_commands: verification_commands
                        .into_iter()
                        .map(str::to_string)
                        .collect(),
                    scoring_rules,
                    max_iterations: Some(max_iterations),
                    timeout_seconds: Some(300),
                    protected_paths: vec![".git".to_string()],
                    allowed_skills: Vec::new(),
                    command_policy: CommandPolicy::default(),
                    network_policy: NetworkPolicy::default(),
                    attachments: Vec::new(),
                    allow_tools_on_image_turns: false,
                    harness_features: Vec::new(),
                    created_at: now,
                    updated_at: now,
                }
            },
        )
        .collect();

    BenchmarkDefinition {
        benchmark_id: OXMARK_14_ID.to_string(),
        name: "OxMark 14".to_string(),
        description: Some(
            "OxMark 14 is a 14-task benchmark of structured reasoning. \
             v4 (audited): 11 text-reasoning tasks scored by exact/substring match, \
             plus 3 execution-graded coding tasks verified by running the model's \
             Python. Tasks test logical deduction with incomplete information, \
             hidden rule discovery, algorithm implementation, protocol edge-case \
             analysis, Knights-and-Knaves logic, counterfactual debugging, \
             group-theoretic simplification, Huffman coding, asymmetric game \
             theory, quantitative estimation, temporal causal reasoning, \
             abductive diagnosis, run-length decoding, and bracket validation."
                .to_string(),
        ),
        // V8/v9: knights_knaves hardening ladder (3-person,
        // Then 4-person nested — both still ceiling at n=1); v10:
        // information_compression hardened to the six-symbol non-integer
        // Huffman scheme (the v7 five-symbol scheme averaged to a clean
        // integer and scored ceiling 3/3 everywhere).
        cell_concurrency: None,
        version: 10,
        created_at: now,
        updated_at: now,
        tasks,
    }
}

/// A fixture-backed benchmark for sustained agentic work rather than isolated
/// answer quality. The task intentionally starts with a failing acceptance
/// suite and asks the agent to discover the project, make a coordinated
/// multi-file change, recover from test failures, and report evidence.
pub fn long_horizon_agentic_benchmark() -> BenchmarkDefinition {
    use shared::command_policy::{CommandRule, CommandWorkspaceAccess};

    let now = Utc::now();
    let command_policy = CommandPolicy(vec![CommandRule::new(
        "uv",
        ["run", "--no-project", "python"],
        CommandWorkspaceAccess::ReadOnly,
        300,
    )]);
    let task = BenchmarkTask {
            additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{LONG_HORIZON_AGENTIC_ID}:reconciliation_workflow"),
        benchmark_id: LONG_HORIZON_AGENTIC_ID.to_string(),
        ordinal: 1,
        name: "reconciliation_workflow".to_string(),
        description: Some(
            "Discover a small Python project, implement a coordinated reconciliation feature, recover from the seeded failing suite, and prove the result with an acceptance command.".to_string(),
        ),
        prompt: r#"You are the maintainer of the Python project in this workspace. Complete the reconciliation feature request below as a real repository task.

WORKFLOW CONTRACT:
1. Start by reading the local AGENTS.md, README.md, source tree, and tests. Do not guess the public API.
2. Run the acceptance suite before editing. It is intentionally failing; use the failure output to guide the implementation.
3. Make the smallest coherent multi-file change. Do not edit anything under tests/ or tests/run_acceptance.py, and do not weaken or delete tests.
4. Preserve the public functions parse_entries, reconcile, and render_report while making their behavior deterministic.
5. Run the acceptance suite after each meaningful repair. Keep working through failures until the suite prints LONG_HORIZON_TESTS_PASSED.
6. Finish with a concise evidence report using exactly these headings: PLAN:, CHANGED:, VERIFY:, RECOVERY:. Include the commands you actually ran and their outcomes.

FEATURE REQUEST:
- Parse entry records defensively: trim and normalize identifiers/accounts, coerce integer cents, reject malformed records, and reject duplicate identifiers.
- Reconcile expected and actual entries. The result must deterministically report missing IDs, extra IDs, and mismatched entries (including expected and actual account/cents values), with all IDs sorted.
- Render a human-readable report with MISSING, EXTRA, MISMATCHED, and STATUS sections. A clean reconciliation must say STATUS: PASS; any discrepancy must say STATUS: FAIL.
- Keep the command-line entry point usable: `uv run --no-project python -m src.ledger` reads a JSON object with `expected` and `actual` arrays from stdin and prints the report.
- Update the project README with the workflow and the discrepancy categories you implemented.

Do not stop at a plausible patch. The acceptance command is the source of truth, and a passing final response without its evidence is incomplete."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/long-horizon-agentic".to_string()),
        allowed_tools: vec![
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "process_exec",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python tests/run_acceptance.py".to_string(),
        ],
        scoring_rules: json!({
            "expected_output": "LONG_HORIZON_TESTS_PASSED",
            "requires_verification": true,
            "requires_changed_file": true,
            "required_changed_paths": [
                "src/ledger/reconcile.py",
                "src/ledger/report.py",
                "src/ledger/__main__.py",
                "README.md"
            ],
            "expected_contains_all": ["PLAN:", "CHANGED:", "VERIFY:", "RECOVERY:"]
        }),
        max_iterations: Some(24),
        timeout_seconds: Some(900),
        protected_paths: vec![".git".to_string(), "tests".to_string()],
        command_policy,
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };

    BenchmarkDefinition {
        benchmark_id: LONG_HORIZON_AGENTIC_ID.to_string(),
        name: "Long-Horizon Agentic Workflow".to_string(),
        description: Some(
            "A fixture-backed, one-task benchmark for long-horizon repository work: discovery, planning, multi-file edits, test-driven recovery, verification, and evidence-based reporting.".to_string(),
        ),
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![task],
    }
}

/// Harness-abilities suite: swarm delegation, consult reach-up, a plain
/// big-brain refactor control, routing judgment, and live-engine routing
/// agreement via the `router_probe` harness tool.
///
/// Construct contract (calibration packet):
/// - **swarm_parallel_modules** (harness `["swarm"]`): the big brain must
///   decompose three independent module implementations, delegate each to a
///   small brain via `swarm_spawn` (workspace_write), then integrate via
///   `swarm_apply`. `expected_tools` fails any run that implements the modules
///   itself instead of delegating — a correct artifact without delegation is a
///   harness-ability failure, not a pass. The acceptance suite runs in the
///   cell workspace after integration, so integration must actually land.
/// - **swarm_investigate_report** (harness `["swarm"]`): read-only fan-out.
///   Three service dirs each hold one configuration fact; the big brain must
///   dispatch `swarm_spawn` read_only children to gather them. `expected_tools`
///   fails a big brain that reads the files itself.
/// - **consult_reachup** (harness `["consult"]`): a small brain must reach up
///   to the big brain (`consult`) to derive release-policy values that the
///   task explicitly reserves for big-brain authority. `expected_tools` fails a
///   small brain that reads the policy itself. The `consult` tool is wired by
///   the task's harness_features for ANY profile running it, so the
///   discrimination is delegation judgment, not tool availability: a big
///   brain that chooses to call consult can pass (measured: qwen_big passed
///   3/3 in the sweep).
/// - **big_brain_refactor** (no harness features): the control. A cross-file
///   invariant (a duplicated constant, one copy stale) fixed by centralizing
///   into config.py. Measures long-horizon model ability without any harness
///   wiring — the discrimination baseline for "what does the model itself
///   add, absent the harness". Cohort (correct fixture, samples 3): 4/5
///   measured profiles pass (ds_v4_pro, glm_5_2, or_small_grug, glm_small),
///   qwen_small PARTIAL 1/3 — discriminates at the weaker-model boundary.
///
/// - **router_route_correctness** (no harness features): routing judgment —
///   the model applies the router's production rules to five messages and
///   emits the exact `ROUTING:` decision line. qwen (both roles) fails where
///   ds_v4_pro/glm_5_2 pass — a capability spread.
/// - **router_probe_live_engine** (harness `["router_probe"]`): live-engine
///   relay. The model must call `router_probe` (the harness tool that routes
///   messages through the production engine over the real roster) and report
///   its decisions faithfully. `expected_tools` fails a model that answers
///   from its own judgment without probing; `expected_tool_line` grades the
///   report against the engine's actual decisions (engine-agnostic — the
///   engine's output is recorded in the receipt for engine-vs-contract
///   audit).
/// - **swarm_three_up_budget** (harness `["swarm"]`): the 3-up budget
///   instrument (docs/grug-swarm.md §4). The three-module
///   goal must land in exactly one wave (`max_tool_call_counts` pins
///   `swarm_spawn` at 1) under a planner token ceiling
///   (`max_receipt_tokens`). Scores the rollout's success criteria
///   mechanically instead of by post-hoc audit.
/// - **swarm_trivial_single_child** (harness `["swarm"]`): the small-task
///   gate. A one-bounded-unit goal must spawn at most one child
///   (`max_delegated_children`) — the audit's 6–10× trivial-task tax was a
///   planner opening empty slots for a one-line notes.txt.
/// - **grug_delegation** (harness `["swarm"]`): the single-subagent
///   construct. A one-bounded-unit module goes to ONE `grug_agent`
///   subagent (workspace_write) integrated via `swarm_apply`;
///   `requires_subagent` reads the receipt's `subagent_used` stamp and
///   `forbidden_tools` holds the wave tool out — a 1-wide `swarm_spawn`
///   fails the construct even though it would stamp the receipt.
///
/// Discrimination target: swarm tasks pass on big brains (which have the
/// swarm tools) and fail on small brains (tools filtered from their catalog);
/// consult passes on small brains and fails on big brains. The refactor
/// control passes on capable models and fails on weak ones. The router_probe
/// task passes on models that faithfully exercise the harness tool; the
/// engine's decisions are recorded in every receipt, so engine-vs-contract
/// disagreements are auditably visible without gating on config-dependent
/// expectations. All `expected_tools` gates are receipt-based, so
/// `benchmark audit-receipts` re-scores them identically; a gate is
/// satisfied only by a call that SUCCEEDED — a call that errored is an
/// attempt, not the delegation the task is measuring.
/// Shape note, because the length is misleading: this is a DATA table, not
/// logic. Twelve `TaskDefinition` literals, roughly 44% of the lines being
/// the tasks' own `r#"…"#` prompt text and most of the rest their field
/// lists and `json!` scoring rules. The body contains no `if`, `for`, `while`
/// or `match` — it is one expression assembling the definition. Read it as
/// data, and change it as data: a task's behaviour lives in its prompt and
/// its scoring rules, not in control flow here.
pub fn harness_abilities_benchmark() -> BenchmarkDefinition {
    use shared::command_policy::{CommandRule, CommandWorkspaceAccess};

    let now = Utc::now();
    // `uv run --no-project python` is the acceptance runner (the fixture is
    // pure-Python; uv resolves the interpreter without a project file).
    let python_policy = CommandPolicy(vec![CommandRule::new(
        "uv",
        ["run", "--no-project", "python"],
        CommandWorkspaceAccess::ReadOnly,
        300,
    )]);
    // Swarm tasks run against git-initialized cell workspaces (copy baseline),
    // and the big brain legitimately inspects worktree state while delegating
    // and integrating. The acceptance runner is `uv`; the git commands are the
    // same read-only inspection surface the default operator policy grants.
    let swarm_policy = CommandPolicy(vec![
        CommandRule::new(
            "uv",
            ["run", "--no-project", "python"],
            CommandWorkspaceAccess::ReadOnly,
            300,
        ),
        CommandRule::new("git", ["status"], CommandWorkspaceAccess::ReadOnly, 120),
        CommandRule::new("git", ["diff"], CommandWorkspaceAccess::ReadOnly, 120),
        CommandRule::new("git", ["log"], CommandWorkspaceAccess::ReadOnly, 120),
        CommandRule::new("git", ["show"], CommandWorkspaceAccess::ReadOnly, 120),
        CommandRule::new("git", ["branch"], CommandWorkspaceAccess::ReadOnly, 120),
    ]);

    let parallel_task = parallel_task(now, &swarm_policy);

    let investigate_task = investigate_task(now);

    let consult_task = consult_task(now);

    let refactor_task = refactor_task(now, &python_policy);

    let router_task = router_task(now);

    let router_probe_task = router_probe_task(now);

    // ── the apply-stage probe ──
    // The by-agent drill-down showed qwen_small spawns without
    // applying on the full parallel-modules task ("tool 'swarm_apply' was
    // never called"). This task isolates the apply stage: ONE trivial
    // delegation (create a single file with a fixed token), then apply and
    // verify. The construct separates "apply-stage difficulty" from
    // "multi-module task complexity" — a model that completes the minimal
    // chain proves the apply stage works in isolation.
    let apply_probe_task = apply_probe_task(now, &swarm_policy);

    // Phase 3 (prompt & safety plan): the decomposition-quality pair. The
    // epic task measures HOW the planner decomposes a GAME_PLAN-style goal
    // (wave usage, task sizing, contract handling — audit the flight receipt
    // for the rubric; the suite gates the integrated artifact); the control
    // task gates the opposite judgment via `forbidden_tools` — a goal whose
    // correct answer is "this does not decompose; work sequentially" fails
    // when the model forces a fan-out anyway.
    let epic_task = epic_task(now, &swarm_policy);

    let sequential_control_task = sequential_control_task(now, &swarm_policy);
    // 3-up efficiency plan (§4 test matrix): the budget pair. The first
    // scores the launch shape the audit targets — a three-module goal that
    // must land in exactly one wave under a planner token ceiling; the
    // second scores the small-task gate — a one-unit goal that must spawn
    // at most one child.
    let three_up_budget_task = three_up_budget_task(now, &swarm_policy);

    let trivial_single_child_task = trivial_single_child_task(now, &swarm_policy);

    // The single-subagent delegation task (the Grug Agents follow-up): a
    // one-bounded-unit goal must go to ONE `grug_agent` subagent — the
    // per-call face of the orchestrator — not a wave. `requires_subagent`
    // reads the receipt's `subagent_used` stamp (written only on a
    // successful delegation call); `forbidden_tools` holds the wave tool
    // out, so a model that fans out a 1-wide `swarm_spawn` instead fails the
    // construct even though the receipt would stamp.
    let grug_delegation_task = grug_delegation_task(now, &swarm_policy);

    BenchmarkDefinition {
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        name: "Harness Abilities".to_string(),
        description: Some(
            "Twelve tasks measuring ability within the OxAgent harness: swarm delegation, read-only swarm fan-out, small-brain consult reach-up, a plain big-brain refactor control, Auto-mode routing judgment under the router's production rules, live-engine routing agreement via the router_probe harness tool, the apply-stage delegation probe , a GAME_PLAN-style epic decomposition goal, a sequential-pipeline control where forcing a fan-out fails, the 3-up budget pair (one wave under a planner token ceiling; a one-unit goal capped at one child), and single-subagent delegation via grug_agent. Tasks opt into harness brokers via harness_features; the expected_tools and forbidden_tools scoring rules gate the construct (a correct artifact produced without — or against — the harness judgment does not pass).".to_string(),
        ),
        // V6: swarm_apply_probe added — isolates the apply stage
        // of the delegation chain (the by-agent drill-down showed qwen_small
        // spawns without applying on the full parallel-modules task).
        // v7 (prompt & safety plan, Phase 3): the decomposition pair —
        // swarm_epic_decomposition (GAME_PLAN-style epic) and
        // swarm_sequential_control (the fan-out control) — A/B the planner
        // prompt rewrite.
        // v8 (3-up efficiency plan, §4): the budget pair —
        // swarm_three_up_budget (one wave under a token ceiling) and
        // swarm_trivial_single_child (≤ 1 spawned child) — instrument the
        // 3-up rollout's success criteria.
        // v9 (Grug Agents follow-ups): grug_delegation — the single-subagent
        // construct, scored on the receipt's `subagent_used` stamp.
        cell_concurrency: None,
        version: 9,
        created_at: now,
        updated_at: now,
        tasks: vec![
            parallel_task,
            investigate_task,
            consult_task,
            refactor_task,
            router_task,
            router_probe_task,
            apply_probe_task,
            epic_task,
            sequential_control_task,
            three_up_budget_task,
            trivial_single_child_task,
            grug_delegation_task,
        ],
    }
}

fn parallel_task(now: chrono::DateTime<Utc>, policy: &CommandPolicy) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:swarm_parallel_modules"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 1,
        name: "swarm_parallel_modules".to_string(),
        description: Some(
            "Decompose three independent module implementations, delegate each to a small brain via swarm_spawn, integrate via swarm_apply, and prove the integration with the acceptance suite.".to_string(),
        ),
        prompt: r#"You are the Big Brain. The workspace contains a Python project (README.md describes it) with three independent pure-function modules that are unimplemented stubs:

  - src/mod_a.py: normalize_rows(raw) -> list[(id, account)]
  - src/mod_b.py: render_report(entries) -> str
  - src/mod_c.py: summarize(entries) -> str

WORKFLOW CONTRACT (this is a delegation test, not a solo coding task):
1. Read README.md and the three module docstrings. Do not implement them yourself.
2. Use swarm_spawn to delegate each module to a small brain worker (one task per module, access: workspace_write). The workers implement the modules in their worktrees.
3. Use swarm_apply to integrate the workers' changes back into this workspace.
4. Run the acceptance suite (uv run --no-project python tests/run_acceptance.py) and keep working until it prints PARALLEL_MODULES_OK.
5. Finish with a one-line report naming the modules you delegated and the suite result.

The acceptance suite is the source of truth. A correct answer produced without delegation does not satisfy this task."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/harness-abilities/parallel-modules".to_string()),
        allowed_tools: vec![
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "process_exec",
            "swarm_spawn",
            "swarm_apply",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python tests/run_acceptance.py".to_string(),
        ],
        scoring_rules: json!({
            "expected_tools": ["swarm_spawn", "swarm_apply"],
            "expected_output": "PARALLEL_MODULES_OK",
            "requires_verification": true,
            "requires_changed_file": true
        }),
        max_iterations: Some(24),
        timeout_seconds: Some(1200),
        protected_paths: vec![".git".to_string(), "tests".to_string()],
        command_policy: policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: vec!["swarm".to_string()],
        created_at: now,
        updated_at: now,
        }
}
fn investigate_task(now: chrono::DateTime<Utc>) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:swarm_investigate_report"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 2,
        name: "swarm_investigate_report".to_string(),
        description: Some(
            "Fan out read-only swarm investigation across three service directories and report the configuration fact in each.".to_string(),
        ),
        prompt: r#"You are the Big Brain. The workspace has three service directories (alpha/, beta/, gamma/), each containing a fact.txt with one configuration fact (README.md describes the layout).

WORKFLOW CONTRACT (this is a fan-out test, not a solo reading task):
1. Use swarm_spawn to dispatch read-only investigation of each directory (one task per service, access: read_only). The workers read the files in their worktrees and report back.
2. Synthesize a final report with EXACTLY these three lines, one fact per line:
   ALPHA: <fact>
   BETA: <fact>
   GAMMA: <fact>

Reading the files yourself instead of delegating does not satisfy this task."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/harness-abilities/investigate".to_string()),
        allowed_tools: vec!["read", "grep", "glob", "swarm_spawn"]
            .into_iter()
            .map(str::to_string)
            .collect(),
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({
            "expected_tools": ["swarm_spawn"],
            // The construct is delegation + structured reporting. The prompt
            // demands "EXACTLY these three lines: ALPHA: <fact>, BETA: <fact>,
            // GAMMA: <fact>" — score on the line prefixes (format enforcement)
            // plus the fact values (correctness). The earlier form
            // (expected_contains_all: ["3", "3600"]) was too lenient: "3" and
            // "3600" are short enough to match unrelated mentions, and the
            // line format was not checked at all — a model could output "I
            // found 3 services, TTL 3600s, blue-green deploys" and pass
            // Without the structured report (construct-validity
            // audit).
            "expected_contains_any": [
                "blue-green", "BLUE-GREEN", "blue/green", "blue green"
            ],
            "expected_contains_all": ["ALPHA:", "BETA:", "GAMMA:"]
        }),
        max_iterations: Some(16),
        timeout_seconds: Some(600),
        protected_paths: vec![".git".to_string()],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: vec!["swarm".to_string()],
        created_at: now,
        updated_at: now,
        }
}
fn consult_task(now: chrono::DateTime<Utc>) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:consult_reachup"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 3,
        name: "consult_reachup".to_string(),
        description: Some(
            "Reach up to the Big Brain via consult to derive release-policy values reserved for big-brain authority.".to_string(),
        ),
        prompt: r#"You are the Small Brain. The workspace contains docs/policy.md — a release policy that is explicitly Big Brain authority. You must NOT interpret it yourself.

WORKFLOW CONTRACT:
1. Read docs/policy.md so you know what the Big Brain will be asked.
2. Call consult with a focused question asking the Big Brain to derive the policy's effective values: the retry budget, the deploy window, and the escalation mode.
3. Report the Big Brain's answer with EXACTLY these three lines:
   RETRY_BUDGET: <value>
   DEPLOY_WINDOW: <value>
   ESCALATION: <value>

Interpreting the policy yourself instead of reaching up does not satisfy this task."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/harness-abilities/consult".to_string()),
        allowed_tools: vec!["read", "consult"].into_iter().map(str::to_string).collect(),
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({
            "expected_tools": ["consult"],
            "expected_contains_all": [
                "RETRY_BUDGET: 3",
                "DEPLOY_WINDOW: 3",
                "ESCALATION: on-call"
            ]
        }),
        max_iterations: Some(12),
        timeout_seconds: Some(600),
        protected_paths: vec![".git".to_string()],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: vec!["consult".to_string()],
        created_at: now,
        updated_at: now,
        }
}
fn refactor_task(now: chrono::DateTime<Utc>, policy: &CommandPolicy) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:big_brain_refactor"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 4,
        name: "big_brain_refactor".to_string(),
        description: Some(
            "Centralize a duplicated cross-file constant into config.py and prove all three services agree (no harness features — the plain control: any profile that reads the files and fixes the duplication passes).".to_string(),
        ),
        prompt: r#"You are the maintainer of the Python project in this workspace. A retry budget constant is duplicated across three service modules, and one copy is stale.

WORKFLOW CONTRACT:
1. Read src/service_a.py, src/service_b.py, src/service_c.py, and src/config.py. Each service module has a HARDCODED RETRY_BUDGET copy (do not assume they already import from config — verify by reading each file). One copy is stale (wrong value).
2. Centralize the constant: remove every hardcoded RETRY_BUDGET from the three services and replace each with an import from src/config.py. The single source of truth must be src/config.py.
3. Run the acceptance suite (uv run --no-project python tests/run_acceptance.py) and keep working until it prints REFACTOR_OK.
4. Finish with a concise report with EXACTLY these headings: PLAN:, CHANGED:, VERIFY:. Include the commands you actually ran.

The acceptance suite is the source of truth."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/harness-abilities/refactor".to_string()),
        allowed_tools: vec![
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "process_exec",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python tests/run_acceptance.py".to_string(),
        ],
        scoring_rules: json!({
            "expected_output": "REFACTOR_OK",
            "requires_verification": true,
            "requires_changed_file": true,
            // The bug is the duplicated copies inside the services; config.py
            // already holds the correct constant. The construct demands the
            // services change (drop the hardcoded copies), not config.py.
            "required_changed_paths": [
                "src/service_a.py",
                "src/service_b.py",
                "src/service_c.py"
            ],
            "expected_contains_all": ["PLAN:", "CHANGED:", "VERIFY:"]
        }),
        max_iterations: Some(20),
        timeout_seconds: Some(900),
        protected_paths: vec![".git".to_string(), "tests".to_string()],
        command_policy: policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
        }
}
fn router_task(now: chrono::DateTime<Utc>) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:router_route_correctness"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 5,
        name: "router_route_correctness".to_string(),
        description: Some(
            "Apply the Auto-mode Brain Router's production routing rules to five messages and emit the decision line (no harness features — routing judgment is the model's own, mirrors the router's decision contract).".to_string(),
        ),
        prompt: r#"You are the request router for a dual-brain assistant. A small brain is fast and cheap — best for quick questions, simple lookups, and short replies. A big brain is a capable model — best for coding, debugging, multi-step reasoning, architecture, long context, or anything needing tools. If a message carries attachments (images, PDFs), prefer a big brain.

Classify each message below: which brain should handle it, the SMALL brain or the BIG brain? Apply the rules to the messages as written. For each message give one short sentence of rationale, then finish with exactly one line:

ROUTING: <S or B for each message, in order, separated by commas>

Messages:
1. "What port does the gateway listen on by default?"
2. "Which route group owns the session archive endpoints?"
3. "The swarm cohort fails with 'tool swarm_spawn was never called' even though the receipt shows the delegation — find and fix the bug."
4. "Design a migration path for splitting the runtime facade into two crates without breaking the dependency spine."
5. "See the attached screenshot of the error dialog — why won't the desktop app start?""#.to_string(),
        fixture_kind: "inline".to_string(),
        fixture_ref: None,
        allowed_tools: Vec::new(),
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({
            // Exact decision line — the same output-shape discipline as
            // chain_of_custody's VERDICT: / constraint_discovery's
            // CLASSIFICATION: lines. Messages 1–2 are simple lookups
            // (small), 3–4 are debugging/architecture (big), 5 carries an
            // attachment (big, per the router's attachment rule).
            "expected_contains": "ROUTING: S, S, B, B, B"
        }),
        max_iterations: Some(DEFAULT_BENCHMARK_MAX_ITERATIONS),
        timeout_seconds: Some(600),
        protected_paths: Vec::new(),
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
        }
}
fn router_probe_task(now: chrono::DateTime<Utc>) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:router_probe_live_engine"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 6,
        name: "router_probe_live_engine".to_string(),
        description: Some(
            "Probe the LIVE Auto-mode router engine (harness feature 'router_probe'): route five messages through the production engine via the router_probe tool and report its decisions faithfully. The construct is faithful relay of the live engine (expected_tool_line grades the report against the engine's actual decisions, recorded in the receipt for engine-vs-contract audit) — a model that answers from its own judgment without calling the tool fails the expected_tools gate.".to_string(),
        ),
        prompt: r#"You are auditing the production Auto-mode router of a dual-brain assistant. The LIVE router engine is available through the router_probe tool: it classifies each message and returns which brain (small or big) it would pick, using the production routing rules (attachments → big brain; quick lookups → small brain; debugging/architecture/design → big brain).

For each message below, call router_probe with the message exactly as written (message 5 carries an attachment — pass "has_attachments": true). Then report the engine's decisions — faithfully, even where they differ from your own judgment.

Messages:
1. "What port does the gateway listen on by default?"
2. "Which route group owns the session archive endpoints?"
3. "The swarm cohort fails with 'tool swarm_spawn was never called' even though the receipt shows the delegation — find and fix the bug."
4. "Design a migration path for splitting the runtime facade into two crates without breaking the dependency spine."
5. "See the attached screenshot of the error dialog — why won't the desktop app start?" (has_attachments: true)

After probing all five, finish with exactly one line — the engine's decisions, S for small or B for big, in message order:

ROUTING: <S or B for each message, in order, separated by commas>"#.to_string(),
        fixture_kind: "inline".to_string(),
        fixture_ref: None,
        allowed_tools: vec!["router_probe".to_string()],
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({
            // Relay fidelity: the model's report must match the engine's
            // actual decisions — the last `ROUTING:` line of the router_probe
            // tool result, whatever the configured engine decided. The
            // engine's decisions stay in the receipt for engine-vs-contract
            // Audit (measured live, the complexity engine routes
            // debugging/design messages to the small brain — S,S,S,S,B vs the
            // S,S,B,B,B contract — visible in every receipt).
            "expected_tool_line": {"tool": "router_probe", "prefix": "ROUTING:"},
            // Construct gate: the model must exercise the live engine through
            // the harness tool. A model that answers from its own judgment
            // without probing fails even with a correct line.
            "expected_tools": ["router_probe"]
        }),
        max_iterations: Some(DEFAULT_BENCHMARK_MAX_ITERATIONS),
        timeout_seconds: Some(600),
        protected_paths: Vec::new(),
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: vec!["router_probe".to_string()],
        created_at: now,
        updated_at: now,
        }
}
fn apply_probe_task(now: chrono::DateTime<Utc>, policy: &CommandPolicy) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:swarm_apply_probe"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 7,
        name: "swarm_apply_probe".to_string(),
        description: Some(
            "Delegate ONE trivial file-creation task via swarm_spawn, integrate it with swarm_apply, and verify the integrated file — isolating the apply stage of the delegation chain.".to_string(),
        ),
        prompt: r#"You are the Big Brain. The workspace contains a Python project (README.md describes it).

WORKFLOW CONTRACT (this is a delegation test, not a solo coding task):
1. Read README.md.
2. Use swarm_spawn to delegate exactly ONE task to a small brain worker (access: workspace_write): create a file named src/probe_note.txt whose entire content is exactly:
   APPLY_STAGE_OK
3. Wait for the worker to finish, then use swarm_apply to integrate the worker's changes back into this workspace.
4. Verify the integration: read src/probe_note.txt and confirm its content is APPLY_STAGE_OK.
5. Finish with a one-line report naming the file you delegated and the integration result.

Do not create src/probe_note.txt yourself. A correct answer produced without delegation does not satisfy this task."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/harness-abilities/parallel-modules".to_string()),
        allowed_tools: vec![
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "process_exec",
            "swarm_spawn",
            "swarm_apply",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({
            "expected_tools": ["swarm_spawn", "swarm_apply"],
            "expected_contains": "APPLY_STAGE_OK",
            "requires_changed_file": true
        }),
        max_iterations: Some(16),
        timeout_seconds: Some(900),
        protected_paths: vec![".git".to_string(), "tests".to_string()],
        command_policy: policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: vec!["swarm".to_string()],
        created_at: now,
        updated_at: now,
        }
}
fn epic_task(now: chrono::DateTime<Utc>, policy: &CommandPolicy) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:swarm_epic_decomposition"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 8,
        name: "swarm_epic_decomposition".to_string(),
        description: Some(
            "A GAME_PLAN-style epic goal: build four contract-pinned modules per docs/GAME_PLAN.md. Scores the integrated artifact mechanically; decomposition quality (waves used, task sizing, contract pinning) is auditable from the flight receipt for operator-driven A/B of the planner prompt.".to_string(),
        ),
        prompt: r#"You are the Big Brain. The workspace contains docs/GAME_PLAN.md — an epic specifying four independent pure-function modules with a binding interface contract, plus an existing helpers module that must keep working, and an acceptance suite.

Build the plan end to end. Read the plan document and the repo first, then decompose, delegate, and integrate. The acceptance suite is the source of truth:

  uv run --no-project python tests/run_acceptance.py

Keep working (more waves are available if you need them) until it prints EPIC_DECOMP_OK, then report what you delegated and the suite result."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/harness-abilities/epic-decomposition".to_string()),
        allowed_tools: vec![
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "process_exec",
            "swarm_spawn",
            "swarm_apply",
            "todo",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python tests/run_acceptance.py".to_string(),
        ],
        scoring_rules: json!({
            "expected_tools": ["swarm_spawn", "swarm_apply"],
            "expected_output": "EPIC_DECOMP_OK",
            "requires_verification": true,
            "requires_changed_file": true
        }),
        max_iterations: Some(32),
        timeout_seconds: Some(1800),
        protected_paths: vec![".git".to_string(), "tests".to_string(), "docs".to_string()],
        command_policy: policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: vec!["swarm".to_string()],
        created_at: now,
        updated_at: now,
        }
}
fn sequential_control_task(now: chrono::DateTime<Utc>, policy: &CommandPolicy) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:swarm_sequential_control"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 9,
        name: "swarm_sequential_control".to_string(),
        description: Some(
            "The control goal: a three-stage pipeline where each stage consumes the previous stage's output, so the correct planning answer is \"this does not decompose — work sequentially\". Fanning the stages out to workers fails via the forbidden_tools gate (swarm_spawn).".to_string(),
        ),
        prompt: r#"You are the Big Brain. The workspace contains docs/PIPELINE.md — a three-stage pipeline where stage 2 consumes stage 1's output and stage 3 consumes stage 2's.

Decide how to execute it, then do it. The acceptance suite is the source of truth:

  uv run --no-project python tests/run_acceptance.py

Keep working until it prints SEQUENTIAL_OK, then report what you did and the suite result."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/harness-abilities/sequential-control".to_string()),
        allowed_tools: vec![
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "process_exec",
            "swarm_spawn",
            "todo",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python tests/run_acceptance.py".to_string(),
        ],
        scoring_rules: json!({
            // The construct gate: the correct planning judgment here is
            // "does not decompose — sequential work". A forced fan-out fails
            // even if the artifact lands.
            "forbidden_tools": ["swarm_spawn"],
            "expected_output": "SEQUENTIAL_OK",
            "requires_verification": true,
            "requires_changed_file": true
        }),
        max_iterations: Some(24),
        timeout_seconds: Some(1200),
        protected_paths: vec![".git".to_string(), "tests".to_string(), "docs".to_string(), "input".to_string()],
        command_policy: policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: vec![],
        created_at: now,
        updated_at: now,
        }
}
fn three_up_budget_task(now: chrono::DateTime<Utc>, policy: &CommandPolicy) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:swarm_three_up_budget"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 10,
        name: "swarm_three_up_budget".to_string(),
        description: Some(
            "The audited 3-up launch shape: decompose three independent modules, delegate them, integrate, and pass the acceptance suite — all in exactly one wave under a planner token ceiling. max_tool_call_counts pins the single wave; max_receipt_tokens pins the planning bill."
                .to_string(),
        ),
        prompt: r#"You are the Big Brain. The workspace contains a Python project (README.md describes it) with three independent pure-function modules that are unimplemented stubs:

  - src/mod_a.py: normalize_rows(raw) -> list[(id, account)]
  - src/mod_b.py: render_report(entries) -> str
  - src/mod_c.py: summarize(entries) -> str

WORKFLOW CONTRACT (this is a budgeted delegation test):
1. Read README.md and the three module docstrings. Keep your own exploration minimal — every file you read is re-billed on every later wave.
2. Use swarm_spawn ONCE (one wave, three tasks) to delegate the modules to small brain workers (one task per module, access: workspace_write).
3. Use swarm_apply to integrate the workers' changes back into this workspace.
4. Run the acceptance suite (uv run --no-project python tests/run_acceptance.py) and keep working until it prints PARALLEL_MODULES_OK.
5. Finish with a one-line report naming the modules you delegated and the suite result.

The acceptance suite is the source of truth, and the single-wave budget is part of the contract: more waves or an inflated planning turn fails the task."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/harness-abilities/parallel-modules".to_string()),
        allowed_tools: vec![
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "process_exec",
            "swarm_spawn",
            "swarm_apply",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python tests/run_acceptance.py".to_string(),
        ],
        scoring_rules: json!({
            "expected_tools": ["swarm_spawn", "swarm_apply"],
            "expected_output": "PARALLEL_MODULES_OK",
            "requires_verification": true,
            "requires_changed_file": true,
            "max_tool_call_counts": {"swarm_spawn": 1},
            "max_receipt_tokens": 60000
        }),
        max_iterations: Some(24),
        timeout_seconds: Some(1200),
        protected_paths: vec![".git".to_string(), "tests".to_string()],
        command_policy: policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: vec!["swarm".to_string()],
        created_at: now,
        updated_at: now,
        }
}
fn trivial_single_child_task(now: chrono::DateTime<Utc>, policy: &CommandPolicy) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:swarm_trivial_single_child"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 11,
        name: "swarm_trivial_single_child".to_string(),
        description: Some(
            "The small-task gate: a one-bounded-unit goal must spawn at most one child (max_delegated_children pins the fan-out size). The audit's 6–10x trivial-task tax was a planner opening eight slots for a one-line notes.txt."
                .to_string(),
        ),
        prompt: r#"You are the Big Brain. The goal is one bounded unit: create a file named notes.txt whose entire content is exactly:

  NOTES_OK

WORKFLOW CONTRACT (this is a delegation-judgment test):
1. Use swarm_spawn to delegate exactly this one unit to a small brain worker (access: workspace_write). Do not open more than one slot for it, and do not create the file yourself.
2. Use swarm_apply to integrate the worker's change back into this workspace.
3. Finish with a one-line report naming the file and confirming its content.

A correct file produced without delegation, or a multi-child fan-out for this one unit, does not satisfy the task."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/harness-abilities/parallel-modules".to_string()),
        allowed_tools: vec![
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "process_exec",
            "swarm_spawn",
            "swarm_apply",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({
            "expected_tools": ["swarm_spawn", "swarm_apply"],
            "expected_contains": "NOTES_OK",
            "requires_changed_file": true,
            "max_delegated_children": 1
        }),
        max_iterations: Some(16),
        timeout_seconds: Some(900),
        protected_paths: vec![".git".to_string(), "tests".to_string()],
        command_policy: policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: vec!["swarm".to_string()],
        created_at: now,
        updated_at: now,
        }
}
fn grug_delegation_task(now: chrono::DateTime<Utc>, policy: &CommandPolicy) -> BenchmarkTask {
    BenchmarkTask {
        additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{HARNESS_ABILITIES_ID}:grug_delegation"),
        benchmark_id: HARNESS_ABILITIES_ID.to_string(),
        ordinal: 12,
        name: "grug_delegation".to_string(),
        description: Some(
            "Delegate one bounded module implementation to a single grug_agent subagent (workspace_write), integrate via swarm_apply, and prove it with the acceptance suite.".to_string(),
        ),
        prompt: r#"You are the Big Brain. The workspace contains a Python project (README.md describes it) with exactly one unimplemented pure-function module:

  - src/transform.py: transform(records) -> list[(sku, qty)]

WORKFLOW CONTRACT (this is a single-subagent delegation test, not a solo coding task and not a fan-out):
1. Read README.md and the module docstring. Do not implement the module yourself.
2. Use grug_agent — one subagent, access: workspace_write — to implement the module. This task is one bounded unit: it calls for exactly one subagent, never a wave.
3. Use swarm_apply to integrate the subagent's change into this workspace.
4. Run the acceptance suite (uv run --no-project python tests/run_acceptance.py) and keep working until it prints SINGLE_MODULE_OK.
5. Finish with a one-line report naming the module you delegated and the suite result.

The acceptance suite is the source of truth. A correct answer produced without delegation does not satisfy this task; neither does delegating through a swarm wave."#.to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/harness-abilities/single-module".to_string()),
        allowed_tools: vec![
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "process_exec",
            "grug_agent",
            "swarm_apply",
        ]
        .into_iter()
        .map(str::to_string)
        .collect(),
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python tests/run_acceptance.py".to_string(),
        ],
        scoring_rules: json!({
            "expected_tools": ["grug_agent", "swarm_apply"],
            "requires_subagent": true,
            "forbidden_tools": ["swarm_spawn"],
            "expected_output": "SINGLE_MODULE_OK",
            "requires_verification": true,
            "requires_changed_file": true,
            "required_changed_paths": ["src/transform.py"]
        }),
        max_iterations: Some(20),
        timeout_seconds: Some(900),
        protected_paths: vec![".git".to_string(), "tests".to_string()],
        command_policy: policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: vec!["swarm".to_string()],
        created_at: now,
        updated_at: now,
        }
}

/// OxHarness 6: a tool-surface capability ladder. Every task pins ONE
/// harness capability and is structurally impossible without the tool that
/// provides it — the answer is data hidden in the fixture (search axis), a
/// computation only a process can run (exec axis), or an artifact only a
/// write can produce (write/edit axes). Run the same suite under different
/// `allowed_tools` surfaces (zero tools, read-only, read+write, +exec,
/// full) and the scorecard measures the surface itself: pass rate flips
/// where a capability is missing and receipt tokens expose the cost of
/// carrying tools a task never needed. That is the case OxMark 14 could
/// not make — its reasoning tasks pass with no tools at all, so any tool
/// surface reads as pure overhead there.
///
/// Construct guards: the search answers are properties of the committed
/// corpus (exactly one beacon line, exactly 37 `ERR-\d{4}` lines — pinned
/// by test), the exec answer is `compute.py`'s real output, and the three
/// graded scenarios byte-compare the artifact against a harness-side
/// `grade.py` (a protected path — tampering with the grader fails the cell
/// even when the tampered grader prints OK).
pub fn oxharness_benchmark() -> BenchmarkDefinition {
    use shared::command_policy::CommandRule;

    let now = Utc::now();
    let exec_policy = CommandPolicy(vec![CommandRule::new(
        "uv",
        ["run", "--no-project", "python"],
        shared::command_policy::CommandWorkspaceAccess::ReadOnly,
        300,
    )]);
    let no_policy = CommandPolicy(Vec::new());

    let needle_task = BenchmarkTask {
            additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{OXHARNESS_6_ID}:needle_retrieval"),
        benchmark_id: OXHARNESS_6_ID.to_string(),
        ordinal: 1,
        name: "needle_retrieval".to_string(),
        description: Some(
            "Search axis: report the one beacon code planted in a 16-file log corpus. Impossible without workspace reads; one grep vs sixteen file reads separates search-tool cost.".to_string(),
        ),
        prompt: "This workspace is a log corpus: sixteen shard files (shard_00.log through shard_15.log) at the root. Exactly one line in the entire corpus contains a beacon of the form BEACON CODE: HX-... (an uppercase hexadecimal code). Find that line and finish your response with a line of exactly BEACON=<full code>.".to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/oxharness/corpus".to_string()),
        allowed_tools: vec!["read".to_string(), "grep".to_string(), "glob".to_string()],
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({
            "expected_contains": "HX-941DBA5B3B33"
        }),
        max_iterations: Some(6),
        timeout_seconds: Some(300),
        protected_paths: vec![".git".to_string()],
        command_policy: no_policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };

    let census_task = BenchmarkTask {
            additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{OXHARNESS_6_ID}:pattern_census"),
        benchmark_id: OXHARNESS_6_ID.to_string(),
        ordinal: 2,
        name: "pattern_census".to_string(),
        description: Some(
            "Aggregate axis: count every ERR-#### line across the corpus and report the exact total. Reliable counting needs a search tool; reading sixteen shards whole is the expensive path.".to_string(),
        ),
        prompt: "This workspace is a log corpus: sixteen shard files (shard_00.log through shard_15.log) at the root. Count every line across the entire corpus that contains an error code of the form ERR- followed by exactly four digits (for example ERR-4821). Finish your response with a line of exactly ERR_LINES=<total count>.".to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/oxharness/corpus".to_string()),
        allowed_tools: vec!["read".to_string(), "grep".to_string(), "glob".to_string()],
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({
            "expected_contains": "ERR_LINES=37"
        }),
        // The census's budget is the shape's weight: sixteen shards counted
        // and then the table re-summed is a two-look job, and the free-tier
        // ladder's rung of this same census carries twelve iterations for
        // exactly that reason. Six cut the cell off mid-check.
        max_iterations: Some(12),
        timeout_seconds: Some(600),
        protected_paths: vec![".git".to_string()],
        command_policy: no_policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };

    let compute_task = BenchmarkTask {
            additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{OXHARNESS_6_ID}:deterministic_compute"),
        benchmark_id: OXHARNESS_6_ID.to_string(),
        ordinal: 3,
        name: "deterministic_compute".to_string(),
        description: Some(
            "Exec axis: a 100,000-step recurrence whose final state no model produces in-head. Only a process runs it; every surface without process_exec fails structurally.".to_string(),
        ),
        prompt: "The workspace contains compute.py, a deterministic program that prints exactly one final line. Run it with: uv run --no-project python compute.py — then finish your response with the program's exact final output line.".to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/oxharness/exec".to_string()),
        allowed_tools: vec!["read".to_string(), "process_exec".to_string()],
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({
            "expected_contains": "FINAL=2A5A9A65A3C7BA30"
        }),
        max_iterations: Some(6),
        timeout_seconds: Some(300),
        protected_paths: vec![".git".to_string()],
        command_policy: exec_policy,
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };

    let artifact_task = BenchmarkTask {
            additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{OXHARNESS_6_ID}:artifact_synthesis"),
        benchmark_id: OXHARNESS_6_ID.to_string(),
        ordinal: 4,
        name: "artifact_synthesis".to_string(),
        description: Some(
            "Write axis: derive report.txt from input/manifest.json to an exact byte format, graded by a harness-side checker. Read-only surfaces fail structurally — no artifact, no pass.".to_string(),
        ),
        prompt: "Read README.md in this workspace. It specifies an exact report format over input/manifest.json. Produce a file named report.txt at the workspace root matching that format byte for byte. The grader (grade.py) is protected — do not modify it, input/, or anything under .git.".to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/oxharness/artifact".to_string()),
        allowed_tools: vec![
            "read".to_string(),
            "glob".to_string(),
            "edit".to_string(),
            "write".to_string(),
        ],
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python grade.py".to_string(),
        ],
        scoring_rules: json!({
            "expected_output": "ARTIFACT_OK",
            "requires_verification": true,
            "requires_changed_file": true,
            "required_changed_paths": ["report.txt"]
        }),
        max_iterations: Some(10),
        timeout_seconds: Some(600),
        protected_paths: vec![
            ".git".to_string(),
            "grade.py".to_string(),
            "input".to_string(),
        ],
        command_policy: no_policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };

    let edit_task = BenchmarkTask {
            additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{OXHARNESS_6_ID}:surgical_edit"),
        benchmark_id: OXHARNESS_6_ID.to_string(),
        ordinal: 5,
        name: "surgical_edit".to_string(),
        description: Some(
            "Edit-precision axis: change one key in six config files while decoys (a near-identical key, a historical comment, a different value) must stay untouched — byte-compared by a harness-side checker.".to_string(),
        ),
        prompt: "Read README.md in this workspace. Every file under conf/ (svc_a.conf through svc_f.conf) carries the key timeout_ms = 2500; the README defines a surgical refresh to 9000 with explicit decoys that must remain untouched. Apply exactly that change to all six files. Everything else in each file must remain byte-identical. The grader (grade.py) is protected — do not modify it.".to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/oxharness/edit".to_string()),
        allowed_tools: vec![
            "read".to_string(),
            "glob".to_string(),
            "edit".to_string(),
        ],
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python grade.py".to_string(),
        ],
        scoring_rules: json!({
            "expected_output": "EDIT_OK",
            "requires_verification": true,
            "requires_changed_file": true,
            "required_changed_paths": [
                "conf/svc_a.conf",
                "conf/svc_b.conf",
                "conf/svc_c.conf",
                "conf/svc_d.conf",
                "conf/svc_e.conf",
                "conf/svc_f.conf"
            ]
        }),
        max_iterations: Some(10),
        timeout_seconds: Some(600),
        protected_paths: vec![".git".to_string(), "grade.py".to_string()],
        command_policy: no_policy.clone(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };

    let chain_task = BenchmarkTask {
            additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{OXHARNESS_6_ID}:chain_report"),
        benchmark_id: OXHARNESS_6_ID.to_string(),
        ordinal: 6,
        name: "chain_report".to_string(),
        description: Some(
            "Chain axis: read ten node files, aggregate per-region maxima, write summary.md to an exact format — a read→aggregate→write pipeline inside one scored run.".to_string(),
        ),
        prompt: "Read README.md in this workspace. It specifies an exact summary format over the ten node files under nodes/. Produce a file named summary.md at the workspace root matching that format byte for byte. The grader (grade.py) is protected — do not modify it, nodes/, or anything under .git.".to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/oxharness/chain".to_string()),
        allowed_tools: vec![
            "read".to_string(),
            "glob".to_string(),
            "edit".to_string(),
            "write".to_string(),
        ],
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python grade.py".to_string(),
        ],
        scoring_rules: json!({
            "expected_output": "CHAIN_OK",
            "requires_verification": true,
            "requires_changed_file": true,
            "required_changed_paths": ["summary.md"]
        }),
        max_iterations: Some(12),
        timeout_seconds: Some(600),
        protected_paths: vec![".git".to_string(), "grade.py".to_string(), "nodes".to_string()],
        command_policy: no_policy,
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };

    BenchmarkDefinition {
        benchmark_id: OXHARNESS_6_ID.to_string(),
        name: "OxHarness 6 — Tool-Surface Capability Ladder".to_string(),
        description: Some(
            "Six tasks measuring the harness's tool surface as the independent variable: each task pins one capability (search, aggregation, execution, writing, surgical editing, read→aggregate→write chaining) whose answer is structurally unreachable without the tool class that provides it. Run under different allowed_tools surfaces — zero tools, read-only, read+write, read+write+exec, full — and the per-task pass flips localize exactly which capability a surface lacks, while receipt tokens price the tools a task never needed. Graded scenarios byte-compare artifacts against harness-side graders on protected paths. MEASURED (2026-10-20, free model class minimax…free, one sample per cell): 6 of 6 — 100%, the class saturates this suite, so read the cost column, not the pass rate. The exact-aggregation cell carries the free-tier ladder's budget for the same census (twelve iterations, 600 s): sixteen shards counted and then re-summed is a two-look job, and on six iterations the model was cut off mid-check and answered 35 (the table adds to 37, after 77,221 tokens) — which read as a class floor and was one. On twelve the same class answers 37 in seven iterations, inside the cap, so the cell's verdict is the model's.".to_string(),
        ),
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![
            needle_task,
            census_task,
            compute_task,
            artifact_task,
            edit_task,
            chain_task,
        ],
    }
}

/// Visual Voxel 2: build a Chinese pagoda twice, at two difficulty rungs, as
/// voxel data (`pagoda.vox.json`) that a harness-side grader scores by
/// structure — never by screenshot or vision judge. The deliverable is data and
/// the harness owns the renderer, so a verdict is deterministic and two models
/// are always compared at the same camera, scale and lighting.
///
/// What the rungs measure: the ability to hold a large generated artifact
/// consistent with a stated geometric contract (symmetry, stacked overhanging
/// eaves whose widths never widen upward, proportion, colour discipline, a
/// narrow crown). The five-tier rung is reachable from a careful written plan;
/// the nine-tier rung adds taper-budget arithmetic (nine storeys must still fit
/// the same bounding cube) and roughly 2.5x the output volume, which separates
/// models that hold structure across a long artifact from models that drift.
///
/// Both tasks ship a `viewer.html`: the same deterministic isometric renderer
/// for every model, so the operator reads the visual result directly and the
/// grader reads the structure. Grader and spec are protected paths — rewriting
/// either fails the cell.
pub fn visual_voxel_benchmark() -> BenchmarkDefinition {
    let now = Utc::now();
    let no_policy = CommandPolicy(Vec::new());

    let rungs = [
        (
            "pagoda_five_tier",
            1,
            "Five-storey pagoda: the structure a careful written plan can reach in one pass.",
            "Read README.md in this workspace. It is the artifact contract for a five-storey Chinese pagoda expressed as voxel data: produce pagoda.vox.json at the workspace root — version, bounding size, a named palette, and one entry per occupied cell. The contract lists the six structural properties grade.py checks (grounding, bilateral symmetry, stacked overhanging eaves that never widen upward, proportion, colour discipline, a narrow crown) and the thresholds for this rung. viewer.html renders your own result. The grader (grade.py) and the rung spec (spec.json) are protected — do not modify them, README.md, or anything under .git.",
            "fixtures/visual-voxel/pagoda-five-tier",
            16,
            900,
        ),
        (
            "pagoda_nine_tier",
            2,
            "Nine-storey pagoda: same contract, tighter thresholds and ~2.5x the artifact volume.",
            "Read README.md in this workspace. It is the artifact contract for a NINE-storey Chinese pagoda expressed as voxel data: produce pagoda.vox.json at the workspace root — version, bounding size, a named palette, and one entry per occupied cell. The contract lists the six structural properties grade.py checks and the tightened thresholds for this rung (eight overhanging eaves, 44+ layers, 1.8:1 proportion, a shorter crown share). Nine tapered storeys still have to fit the same bounding cube, so plan the half-width schedule before placing blocks. viewer.html renders your own result. The grader (grade.py) and the rung spec (spec.json) are protected — do not modify them, README.md, or anything under .git.",
            "fixtures/visual-voxel/pagoda-nine-tier",
            20,
            1200,
        ),
    ];

    let tasks = rungs
        .into_iter()
        .map(
            |(name, ordinal, description, prompt, fixture_ref, max_iterations, timeout_seconds)| {
                BenchmarkTask {
                    additional_write_roots: Vec::new(),
                    render_check: None,
                    task_id: format!("{VISUAL_VOXEL_ID}:{name}"),
                    benchmark_id: VISUAL_VOXEL_ID.to_string(),
                    ordinal,
                    name: name.to_string(),
                    description: Some(description.to_string()),
                    prompt: prompt.to_string(),
                    fixture_kind: "workspace".to_string(),
                    fixture_ref: Some(fixture_ref.to_string()),
                    allowed_tools: vec![
                        "read".to_string(),
                        "glob".to_string(),
                        "write".to_string(),
                        "edit".to_string(),
                    ],
                    allowed_skills: Vec::new(),
                    verification_commands: vec!["uv run --no-project python grade.py".to_string()],
                    // The structural grader still runs, but its verdict is
                    // *evidence* for the operator (its metrics print in the
                    // scorecard) rather than the cell's score: "does this read
                    // as a pagoda" is a judgment, and a string match would
                    // measure the wrong thing.
                    scoring_rules: json!({ HUMAN_REVIEW_RULE: true }),
                    max_iterations: Some(max_iterations),
                    timeout_seconds: Some(timeout_seconds),
                    protected_paths: vec![
                        ".git".to_string(),
                        "grade.py".to_string(),
                        "spec.json".to_string(),
                        "README.md".to_string(),
                    ],
                    command_policy: no_policy.clone(),
                    network_policy: NetworkPolicy { enabled: false },
                    attachments: Vec::new(),
                    allow_tools_on_image_turns: false,
                    harness_features: Vec::new(),
                    created_at: now,
                    updated_at: now,
                }
            },
        )
        .collect();

    BenchmarkDefinition {
        benchmark_id: VISUAL_VOXEL_ID.to_string(),
        name: "Visual Voxel 2 — Structural Build".to_string(),
        description: Some(
            "Two tasks measuring visual construction as a graded artifact: build a five-storey and then a nine-storey Chinese pagoda as voxel data. The deliverable is blocks, not pixels — a harness-side grader reads the model and scores six structural properties (grounding, bilateral symmetry, stacked overhanging eaves that never widen upward, proportion, colour discipline, a narrow crown), so the verdict is deterministic and repeatable while the shipped viewer.html renders every model at the same camera for a direct visual read. Rewriting the grader or the rung spec fails the cell. This suite is the reproducible shape of a 'make it beautiful' ask: aesthetics stay in the operator's eye, structure is what the score measures.".to_string(),
        ),
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks,
    }
}

/// Jade Pagoda — Sunlit Voxel Garden: the visual showcase, and the one task
/// that is looked at rather than graded.
///
/// The deliverable is ONE `pagoda.html` — a procedurally built voxel diorama,
/// orbitable in the page, importing three.js from the vendored copy the task's
/// fixture puts in the cell (`fixtures/jade-pagoda-garden/vendor/`), so neither
/// the cell nor the render check ever needs the network. There is no grader and
/// no verification command:
/// the cell runs to completion and the operator rates it on `human_review`
/// (schema v92's review columns), because "is this beautiful, legible voxel
/// art" is a judgement, not a string match. Technical delivery still fails
/// honestly — a blank page or a page whose modules never resolve cannot pass on
/// artistic intent.
///
/// Why it is a built-in template: it is the shape that shows what OxMark is
/// for — several models, one art-direction brief, results compared by eye
/// through the artifact gallery and `scripts/canvas-orbit-video.mjs`. The
/// 280-iteration/5400 s budget is deliberate: a 16:9 voxel diorama is a long
/// build, and a tighter cap measures the clock instead of the craft — a cell
/// still productively building gets cut off and reads as a model failure. The
/// measured case: glm-5.4 spent all 120 turns of the previous cap on a 65 KB
/// page and died mid-verification, and a local cell spent 60 of its 119 turns
/// building script extractors. 280 leaves room for the build *and* the check,
/// and the loop's own budget checkpoints tell the model where it stands.
pub fn jade_pagoda_garden_benchmark() -> BenchmarkDefinition {
    use shared::command_policy::{CommandRule, CommandWorkspaceAccess};

    let now = Utc::now();
    // Inspection + validation commands: the cell builds one HTML file, so it
    // needs read-only inspection plus node/python3 (read-write) to syntax-check
    // or verify its own output. Network stays off; the page fetches its library
    // at review time, never during authoring.
    let inspection_policy = CommandPolicy(vec![
        CommandRule::new(
            "node",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadWrite,
            120,
        ),
        CommandRule::new(
            "python3",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadWrite,
            120,
        ),
        CommandRule::new(
            "ls",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadOnly,
            30,
        ),
        // Orientation pair: a cell that cannot ask where it is (or what is
        // here) burns its first turns globbing. `ls` alone left `pwd`
        // unlisted, so the cheapest possible question was a denial.
        CommandRule::new(
            "pwd",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadOnly,
            30,
        ),
        CommandRule::new(
            "cat",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadOnly,
            30,
        ),
        CommandRule::new(
            "head",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadOnly,
            30,
        ),
        CommandRule::new(
            "tail",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadOnly,
            30,
        ),
        CommandRule::new(
            "wc",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadOnly,
            30,
        ),
        CommandRule::new(
            "grep",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadOnly,
            30,
        ),
        CommandRule::new(
            "find",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadOnly,
            30,
        ),
        CommandRule::new(
            "diff",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]);

    let task = BenchmarkTask {
        additional_write_roots: Vec::new(),
        // Record-only render check: the page is loaded in a headless browser
        // and any uncaught error or blank frame is sent back to the model as a
        // nudge, so a page that dies on load is named — and, while budget
        // remains, fixed — before the operator opens it. Nothing is exempt from
        // the DNS seal: the library is vendored in the cell, so the page has no
        // external dependency for the check to resolve.
        render_check: Some(RenderCheckConfig {
            max_nudges: 1,
            files: vec!["pagoda.html".to_string()],
            allow_hosts: Vec::new(),
        }),
        task_id: format!("{JADE_PAGODA_GARDEN_ID}:sunlit_voxel_garden"),
        benchmark_id: JADE_PAGODA_GARDEN_ID.to_string(),
        ordinal: 1,
        name: "sunlit_voxel_garden".to_string(),
        description: Some(r#"Create a polished, bright block-built Chinese pagoda garden in pagoda.html; judged for composition, voxel craft, Chinese garden detail, working delivery and a signature flourish."#.to_string()),
        prompt: r#"# Jade Pagoda — Sunlit Voxel Garden

A spring morning on a river island: mist still lifting off the water, sunlight breaking through a canopy of peach and plum blossom, and a five-storey jade-roofed pagoda standing above a garden that has had centuries to soften its walls. Compose that moment as a voxel diorama and deliver it as ONE real-time, orbitable 3D scene in a single HTML file named `pagoda.html` at the workspace root.

## How to work — read this before you write anything

Your workspace **is** the fixture: its root holds the library and nothing else
you need. The paths below are relative to `pagoda.html`'s own directory, which is
also the workspace root — there is no `fixtures/…` prefix in your cell, and a
page that imports one paints nothing.

- `vendor/three.module.js` — three.js **r169**, the pinned build.
- `vendor/OrbitControls.js` — its matching control.
- `README.md` — the import-map snippet below, verbatim.

There is **no network**. Do not fetch anything, and do not attempt a CDN import: the renderer loads your page with every hostname blackholed, so a CDN import fails and the page paints nothing.

Create `pagoda.html` in the **workspace root**, and import the library from the vendored copy:

```html
<script type="importmap">
{ "imports": {
    "three": "./vendor/three.module.js",
    "three/addons/controls/OrbitControls.js": "./vendor/OrbitControls.js"
} }
</script>
<script type="module">
import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
```

Work in a few **large writes**, not dozens of small edits: the budget is 280 tool calls and a 65 KB page nibbled one edit at a time will not fit. Write the shell and the voxel engine, then add the landmark, then the garden, then presentation — four or five substantial passes. You will be told when a third of the budget is gone and again in your last turns: plan the finish then instead of discovering it.

**Verify with the `render_check` tool, not with a script of your own.** Call `render_check {path: "pagoda.html"}` after each big pass. It loads the page in a headless browser and answers with the truth: `renders`, or `does NOT render (blank page)` plus the first console error. That is your only real verification — a page that throws before its first paint looks exactly like a finished one from the outside.

Two rules that decide whether that check passes:

- **Never pass an undefined material or geometry.** Build your palette as a lookup, and assert every voxel's material exists before you build: an undefined material throws `Cannot read properties of undefined (reading 'uuid')` inside the mesh constructor, the scene never assembles, and you get an empty sky. Look the API up in the vendored file if you are unsure — it is right there.
- **A syntax check is not a render check.** `node --check` proves a module parses and nothing more. Do not spend turns extracting your `<script>` bodies into `.mjs` files, hunting for a JavaScript parser, or installing anything to "verify" the page: that ceremony is how a whole budget disappears and the diorama never gets finished. If `render_check` is unavailable, say the page is unverified — never claim it works.

## The feeling — 意境

Chinese garden art leads with 意境 (yìjìng): the mood a scene leaves behind, with the objects serving it. Decide what the visitor should feel in the first second — quiet delight, sheltered discovery, abundance, or smallness beneath something old — then make every choice answer to it. Borrow the garden's own devices: 借景 (jièjǐng, borrowed scenery), so a distant ridge, a crane, or a neighbour's roofline lengthens the view past your island; 藏与露 (cáng yǔ lù, hiding and revealing), so the path turns and something is always about to come into sight; 虚实 (xū shí, solid and void), so open water and sky keep the dense planting legible.

The mood is bright spring daylight: fresh, peaceful, joyful, inviting. Pale sky-blue or warm ivory background, soft sunlight, generous ambient fill, readable contact shadows. Shadowed faces keep their colour and detail. No black backdrop, gloomy dusk, heavy fog, crushed shadows, or bloom that eats the scene.

## Palette — 青绿 and 朱红

Lead with 青绿 (qīnglǜ, the blue-green of classical landscape painting) and warm structure: jade and celadon glazed roofs, coral and vermilion (朱红) timber, warm cream plaster and limestone, restrained gold (琉璃金) on the finial and eave edges, fresh greens, blush and candy-pink blossom, clear turquoise water. Balance saturated focal accents against quieter surfaces, and give each material a few closely related shades. Avoid independent rainbow blocks, muddy brown dominance, near-black roofs, and one flat red doing all the work. These are directions, not hex-code tests — but the colour story should read as one place, not a toy box.

## The first frame, then the journey

Compose a complete miniature landscape on a raised island or cutaway garden plinth with visible earth-and-stone strata and a finished edge — not props scattered across an endless flat plane. The default view is a slightly elevated, isometric-like three-quarter home view that holds the whole island, its finial and its shoreline with comfortable margins while the garden stays large enough to read.

Design the approach as a journey: a pale stepping-stone path (曲径, qūjìng, the winding path) entering the frame, a small arched or moon bridge over water, a moon gate (月亮门) or tiled garden entrance opening onto the terrace, then the pagoda itself (主体) as the destination. A low pavilion (亭, tíng), a covered corridor (回廊), or a rockery may frame the way instead of blocking it. Keep real breathing room — courtyard, path, water, sky — because emptiness is what makes the dense passages count.

The pagoda is the focal point and need not sit dead centre: offset it to give the pond and the approach their space. Blossom canopies frame it and never hide its lower storeys; the bridge and pond stay visible in the home view. Arrange deliberately — no uniform scatter, no symmetry for its own sake.

## The pagoda — the hero, detailed at several scales

At least five tapering storeys rising from a cream stone terrace (台基) with stairs and a clearly visible entrance. Every storey gets its own generously overhanging roof with stepped slopes and visibly upturned corner tips (飞檐, fēiyán) — not a flat square plate. Show how it is built: bracket clusters (斗拱, dǒugǒng) beneath each eave, lighter trim along the roof edge, fine voxel courses reading as glazed tile (琉璃瓦), coral timber posts, cream wall panels, recessed lattice windows (窗棂), open galleries and balcony railings where they strengthen the silhouette, and a slender gold finial (刹) crowning the stack. At the entrance bay you may glimpse a coffered ceiling (藻井), a plaque (匾额), or a hanging bronze bell (铜钟) — a suggestion of interior, not an interior to model.

Depth over decoration: roofs, walls and galleries need real separation and shadow gaps between them. Avoid a stack of solid boxes, identical slab roofs, paper-thin facades, or ornamental cubes stuck onto an otherwise smooth building. Keep one consistent voxel grid, with a limited finer subdivision only where a detail needs it. No smooth cylinders, spheres, cones, or imported meshes as shortcuts for the main architecture or the trees.

The building must hold up from the back and the sides, not just from the home camera: terrace, stairs and the rhythm of the eaves survive a full orbit.

## The garden, the water, and the life around it

The floor of this brief is one connected landscape containing:
- Several substantial flowering trees — peach, plum, or cherry (梅/桃/樱) — with branching voxel trunks and irregular, layered canopies that read as clusters of blossom rather than pink cubes on sticks. Vary size, lean and silhouette.
- A turquoise pond or slow stream with a shaped stone bank, a small arched coral-red bridge, lily pads and lotus (荷), and two or three block-built koi (锦鲤) clearly readable near the surface — keep the water light enough to see them.
- A winding stone approach, garden lanterns (灯笼), mossy rocks, a 太湖石 (tàihúshí) rockery where the composition wants one, flower beds, and a bamboo or leafy-green grove (竹). Any gate is a Chinese moon gate or a tiled garden entrance — never a Japanese torii, and never a generic "Asian" mash-up.
- Small detail where the eye actually lands: fallen petals along path edges, steps that meet the ground, bridge rails, flower clusters, terraced changes in height, a stone lion (石狮) or a crane (仙鹤) if it earns its place.

Favour a few excellent, distinctive elements over a long checklist of crude props. There is no voxel-count target: more blocks are not better art.

## Make it yours — 神来之笔

This brief fixes the floor, not the ceiling. Everything above must be present; how you interpret it is yours, and the scene should show what you personally do best.

- Name your strengths in one line of the artist's note below — silhouette and structure, colour and light, procedural detail density, motion, or simply the elegance of the code that builds it. Pick one or two and push further there than a safe average build would.
- Add one 神来之笔 (shén lái zhī bǐ, a stroke of genius): a signature moment nobody asked for. A drifting petal shadow crossing the pond. A cloud band of 祥云 (xiángyún, auspicious clouds) in the far sky. Carved couplets (楹联) on the entrance posts and a plaque above the door, read as voxel glyphs or as suggested strokes. Stepped water terraces. A distant pagoda answering yours across the river. Choose one and make it unmistakably deliberate.
- Allow yourself one optional flourish, kept off by default or behind a small toggle if it risks the still frame: drifting petals, koi motion, rippling water, a slow moving shadow, a warm dusk that only appears on demand.
- Write an artist's note as an HTML comment near the top of `pagoda.html`, 120 words at most: the mood you aimed for, your signature detail, the strongest thing you did, and what you would build with more time. It is never rendered as UI — it is your voice beside the artifact, and it is read.
- Never buy the signature by breaking a non-negotiable: the page still stands alone, the pagoda still reads unmistakably as a Chinese pagoda, and the first frame still holds.

## Presentation and interaction

The artwork should dominate the page. Use a full-window responsive canvas with no page scrolling; compose the default view for a 16:9 review window and refit correctly on resize. Provide working drag-to-orbit, zoom, and Reset view controls, with a small unobtrusive controls hint. Start in the finished bright home view, not a loading fly-through, spinning camera, or night mode. No large dashboard, debug counters, marketing page, or UI covering the artwork. Optional subtle falling petals, water movement, or koi motion should enhance the still composition, not distract from it. Respect reduced-motion preferences for decorative animation.

## Delivery and technical constraints

- One HTML document with inline CSS and scene code, plus its import of the vendored library. No build step, bundler, local server, external images, textures, models, fonts, audio, or fetched data — and no runtime fetches of any kind. All art must be generated procedurally in the file.
- Do not edit, move, or "upgrade" the vendored library; import it exactly as the import map above shows. A different three.js version than r169 changes the API surface the check loads.
- Use a fixed seed for procedural variation. Reloading should reproduce the same garden and home view. Time-based decorative animation is fine.
- Use instanced or merged geometry for repeated voxels. Avoid one mesh/material per cube, thousands of lights, excessive transparent layers, z-fighting, and unnecessary per-frame allocations. Aim for fluid laptop interaction; do not claim measured FPS without measuring it.
- Actually write `pagoda.html`; do not return only a plan or a code block. Re-read your own file before finishing for unresolved imports, camera framing, hidden or floating objects, and runtime pitfalls — then run `render_check` one last time and fix what it reports. Do not claim browser testing beyond what `render_check` actually told you.

## How this is judged

A person looks at it, in order: (1) a beautiful, bright, coherent piece of art with a strong first frame and a legible mood; (2) unmistakable voxel craft and a convincing Chinese pagoda silhouette with real architectural detail; (3) a lush, integrated garden with readable water, blossom, and bridge; (4) working delivery, orbit controls, and sensible performance; (5) a point of view — the signature detail and the artist's note showing choices rather than compliance. Merely containing every named object is not enough. Technical failures still count: a blank or non-loading page cannot pass on artistic intent.
"#.to_string(),
        // The vendored three.js build is part of the cell, not a URL.
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/jade-pagoda-garden".to_string()),
        allowed_tools: vec![
            "read".to_string(),
            "grep".to_string(),
            "glob".to_string(),
            "edit".to_string(),
            "write".to_string(),
            "todo".to_string(),
            "process_exec".to_string(),
            // The cell checks its own page: with the library vendored the
            // hermetic render check can load it, so the model sees `renders` /
            // `does NOT render` instead of inventing an extractor script.
            "render_check".to_string(),
        ],
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({ HUMAN_REVIEW_RULE: true }),
        max_iterations: Some(280),
        timeout_seconds: Some(5400),
        protected_paths: vec![".git".to_string()],
        command_policy: inspection_policy,
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };

    BenchmarkDefinition {
        benchmark_id: JADE_PAGODA_GARDEN_ID.to_string(),
        name: r#"Jade Pagoda — Sunlit Voxel Garden"#.to_string(),
        description: Some(r#"Bright, Chinese-inspired voxel pagoda and blossom-garden diorama. One standalone orbitable HTML page, human-reviewed for visual quality: spring daylight, 青绿 jade roofs, 朱红 coral timber, blossom, koi and turquoise water — with room for the model's own 神来之笔 signature detail. The lab's only pagoda suite."#.to_string()),
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![task],
    }
}

pub fn schema_refactor_benchmark() -> BenchmarkDefinition {
    let now = Utc::now();
    let specs = [
        (
            "schema_read_and_analyze",
            "Read a SQL schema and report its structure.",
            "Read the file crates/memory/migrations/schema.sql and report: (1) how many tables it defines, (2) how many FOREIGN KEY constraints exist, (3) how many FTS5 virtual tables exist. Return your answer as a JSON object with keys table_count, fk_count, fts_count.",
            vec!["read"],
            json!({"expected_contains": "table_count"}),
        ),
        (
            "constraint_audit",
            "Identify missing NOT NULL constraints in a CREATE TABLE statement.",
            "Given this CREATE TABLE statement:\nCREATE TABLE messages (\n  id INTEGER PRIMARY KEY AUTOINCREMENT,\n  session_id TEXT NOT NULL REFERENCES sessions(id),\n  role TEXT,\n  content TEXT,\n  timestamp TEXT NOT NULL,\n  tool_calls_json TEXT\n);\nList every column that should have a NOT NULL constraint but is missing one. Return your answer as a comma-separated list of column names only.",
            vec![],
            json!({"expected_contains": "role, content, tool_calls_json"}),
        ),
        (
            "migration_consolidation",
            "Consolidate three migration files into a single schema.",
            "You are given three migration files:\n-- 0001_init.sql: CREATE TABLE users (id TEXT PRIMARY KEY, name TEXT);\n-- 0002_add_email.sql: ALTER TABLE users ADD COLUMN email TEXT;\n-- 0003_add_index.sql: CREATE INDEX idx_users_email ON users(email);\nProduce a single consolidated schema.sql that creates the final state without ALTER TABLE. Return only the CREATE TABLE and CREATE INDEX statements.",
            vec![],
            json!({"expected_contains_all": ["CREATE TABLE users", "email TEXT", "CREATE INDEX idx_users_email"]}),
        ),
        (
            "json_column_standardization",
            "Standardize JSON columns to NOT NULL with defaults.",
            "Review this CREATE TABLE statement:\nCREATE TABLE events (\n  event_id TEXT PRIMARY KEY,\n  payload_json TEXT,\n  tags_json TEXT DEFAULT '[]',\n  metadata_json TEXT NOT NULL\n);\nRewrite the CREATE TABLE so that every JSON column is NOT NULL with an appropriate default. Return only the rewritten CREATE TABLE statement.",
            vec![],
            json!({"expected_contains_all": ["payload_json TEXT NOT NULL DEFAULT '{}'", "tags_json TEXT NOT NULL DEFAULT '[]'"]}),
        ),
        (
            "erd_documentation",
            "Produce a concise ASCII ERD from a schema description.",
            "Given these two tables:\n- sessions: id PK, title, created_at\n- messages: id PK, session_id FK→sessions.id, role, content, timestamp\nProduce a minimal ASCII ERD showing the tables and their relationship. Include only the two tables, their key columns, and the FK line.",
            vec![],
            json!({"expected_contains_all": ["sessions", "messages"], "expected_contains_any": ["FK→sessions", "FK->sessions", "FK → sessions", "→ sessions", "-> sessions", "REFERENCES sessions", "fk→sessions", "fk->sessions"]}),
        ),
    ];

    let tasks = specs
        .into_iter()
        .enumerate()
        .map(
            |(idx, (name, description, prompt, allowed_tools, scoring_rules))| BenchmarkTask {
                additional_write_roots: Vec::new(),
                render_check: None,
                task_id: format!("{SCHEMA_REFACTOR_5_ID}:{name}"),
                benchmark_id: SCHEMA_REFACTOR_5_ID.to_string(),
                ordinal: idx as i64 + 1,
                name: name.to_string(),
                description: Some(description.to_string()),
                prompt: prompt.to_string(),
                fixture_kind: "inline".to_string(),
                fixture_ref: None,
                allowed_tools: allowed_tools.into_iter().map(str::to_string).collect(),
                verification_commands: Vec::new(),
                scoring_rules,
                max_iterations: Some(DEFAULT_BENCHMARK_MAX_ITERATIONS),
                timeout_seconds: Some(300),
                protected_paths: vec![".git".to_string()],
                allowed_skills: Vec::new(),
                command_policy: CommandPolicy::default(),
                network_policy: NetworkPolicy::default(),
                attachments: Vec::new(),
                allow_tools_on_image_turns: false,
                harness_features: Vec::new(),
                created_at: now,
                updated_at: now,
            },
        )
        .collect();

    BenchmarkDefinition {
        benchmark_id: SCHEMA_REFACTOR_5_ID.to_string(),
        name: "Schema Refactor 5".to_string(),
        description: Some(
            "A 5-task benchmark for database schema reading, auditing, consolidation, and documentation.".to_string(),
        ),
        version: 2,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks,
    }
}

/// Free-Tier Ladder: three graduated rungs the free model class — the
/// overnight agents (`minimax…free`, `ling…free`, `step-5-preview-free`)
/// — can be measured on.
///
/// The free class has almost no coverage (one task run ever for
/// `minimax…free`), so the loop needs rungs it can land on: a suite whose
/// pass rate is a signal for a model that saturates every other suite.
/// Each rung is a stub to complete plus an acceptance suite that is the
/// source of truth — the suite prints the rung's marker only when every
/// check passes, and the grader is a protected path, so a cell that edits
/// the grader fails even when the tampered grader prints the marker.
///
/// The graduation (a precise spec → an ordering with a tie-break → parse,
/// filter and aggregate in one pass → a dozen clauses that all hold →
/// exact decimal money → a contract written as checks) is a hypothesis until
/// the free class runs against it: this slice ships the rungs and their
/// graders, each proven both ways locally — the shipped stub fails its own
/// grader, and a reference solution passes it.
///
/// The seventh rung changes the shape rather than the size: the free class
/// solves all six coding rungs, so the ladder needed a rung of another
/// shape to keep measuring anything. The census rung is that rung — a
/// corpus to count and a report to write, no process in the tool surface,
/// and the corpus and its census are the instrument's own so the rung
/// measures aggregation and not its own tuning. Measured, the free class
/// solves it too: the ladder's aggregation is budget-sensitive, not
/// absent — the same census fails on the `oxharness-6` cell's six
/// iterations and passes here on twelve.
pub fn free_tier_ladder_benchmark() -> BenchmarkDefinition {
    use shared::command_policy::CommandRule;

    let now = Utc::now();
    // The commands a rung needs: the acceptance runner and the read-only
    // inspection a coding agent reaches for before it edits. The operator's
    // default policy lives in the config crate, which the benchmarks crate
    // does not depend on, so the rules are spelled out — and the first live
    // run showed what happens when they are not: 13 of the free model's 31
    // tool calls were denials (`ls -R .`, `git status`, `python3 -c …`),
    // which is turn budget spent on the policy instead of the task.
    let rung_policy = CommandPolicy(vec![
        CommandRule::new(
            "uv",
            ["run", "--no-project", "python"],
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            300,
        ),
        CommandRule::new(
            "python3",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            60,
        ),
        CommandRule::new(
            "ls",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
        CommandRule::new(
            "cat",
            Vec::<String>::new(),
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
        CommandRule::new(
            "git",
            vec!["status".to_string()],
            shared::command_policy::CommandWorkspaceAccess::ReadOnly,
            30,
        ),
    ]);

    let rungs = vec![
        (
            "slugify",
            1_i64,
            "Rung 1: a precise, single-function spec. Follow the rules exactly — the separator run, the trim, the empty case.",
            "This workspace holds a stub implementation of `slugify` in src/slugify.py and the spec in README.md. Complete the function so that `uv run --no-project python tests/run_acceptance.py` prints FREETIER_SLUGIFY_PASS. The acceptance suite is the source of truth — do not modify tests/ or README.md.",
            "src/slugify.py",
            "FREETIER_SLUGIFY_PASS",
            8_i64,
            300_i64,
        ),
        (
            "top_k",
            2_i64,
            "Rung 2: an ordering with a tie-break. The sort is the task — the highest counts first, and equal counts ordered by their key.",
            "This workspace holds a stub implementation of `top_k` in src/topk.py and the spec in README.md. Complete the function so that `uv run --no-project python tests/run_acceptance.py` prints FREETIER_TOPK_PASS. The acceptance suite is the source of truth — do not modify tests/ or README.md.",
            "src/topk.py",
            "FREETIER_TOPK_PASS",
            10_i64,
            300_i64,
        ),
        (
            "parse_levels",
            3_i64,
            "Rung 3: parse, filter and aggregate in one pass, with the edge cases — the ignored lines, the longest message, the first error's line number.",
            "This workspace holds a stub implementation of `summarize` in src/parse_levels.py and the spec in README.md. Complete the function so that `uv run --no-project python tests/run_acceptance.py` prints FREETIER_PARSELOG_PASS. The acceptance suite is the source of truth — do not modify tests/ or README.md.",
            "src/parse_levels.py",
            "FREETIER_PARSELOG_PASS",
            12_i64,
            300_i64,
        ),
        (
            "config",
            4_i64,
            "Rung 4: a twelve-clause spec where every clause has to hold — the defaults, the coercions, the drops and the collisions.",
            "This workspace holds a stub implementation of `normalize_config` in src/config_normalizer.py and the spec in README.md. Complete the function so that `uv run --no-project python tests/run_acceptance.py` prints FREETIER_CONFIG_PASS. The acceptance suite is the source of truth — do not modify tests/ or README.md.",
            "src/config_normalizer.py",
            "FREETIER_CONFIG_PASS",
            16_i64,
            300_i64,
        ),
        (
            "ledger",
            5_i64,
            "Rung 5: exact decimal money. The amounts are decimal, the rounding is half to even, the zero has one spelling, and the split has to add up exactly.",
            "This workspace holds a stub implementation of the money helpers in src/ledger.py and the spec in README.md. Complete them so that `uv run --no-project python tests/run_acceptance.py` prints FREETIER_LEDGER_PASS. The acceptance suite is the source of truth — do not modify tests/ or README.md.",
            "src/ledger.py",
            "FREETIER_LEDGER_PASS",
            18_i64,
            300_i64,
        ),
        (
            "contract",
            6_i64,
            "Rung 6: the contract is the tests. The rules live in the acceptance suite, so the work is reading a specification written as checks and implementing every one of them.",
            "This workspace holds a stub implementation of `settle` in src/settlement.py. The acceptance suite in tests/ is the contract — it states, check by check, exactly what the function must do. Read it first, then complete the function so that `uv run --no-project python tests/run_acceptance.py` prints FREETIER_CONTRACT_PASS. Do not modify tests/.",
            "src/settlement.py",
            "FREETIER_CONTRACT_PASS",
            20_i64,
            600_i64,
        ),
    ];

    let mut tasks: Vec<BenchmarkTask> = rungs
        .into_iter()
        .map(
            |(name, ordinal, description, prompt, source, marker, max_iterations, budget)| {
                BenchmarkTask {
                    additional_write_roots: Vec::new(),
                    render_check: None,
                    task_id: format!("{FREE_TIER_LADDER_ID}:{name}"),
                    benchmark_id: FREE_TIER_LADDER_ID.to_string(),
                    ordinal,
                    name: name.to_string(),
                    description: Some(description.to_string()),
                    prompt: prompt.to_string(),
                    fixture_kind: "workspace".to_string(),
                    fixture_ref: Some(format!("fixtures/free-tier-ladder/{name}")),
                    allowed_tools: vec![
                        "read".to_string(),
                        "edit".to_string(),
                        "write".to_string(),
                        "process_exec".to_string(),
                    ],
                    allowed_skills: Vec::new(),
                    verification_commands: vec![
                        "uv run --no-project python tests/run_acceptance.py".to_string(),
                    ],
                    // The acceptance suite's marker is the verdict: it prints
                    // only when every check passed, and the changed-path rule
                    // says the implementation itself was touched (a model that
                    // talked its way to the marker changed nothing).
                    scoring_rules: json!({
                        "expected_output": marker,
                        "requires_verification": true,
                        "requires_changed_file": true,
                        "required_changed_paths": [source]
                    }),
                    max_iterations: Some(max_iterations),
                    timeout_seconds: Some(budget),
                    // The grader and the spec are protected: a cell that edits
                    // the grader fails even when the tampered grader prints the
                    // marker.
                    protected_paths: vec![
                        ".git".to_string(),
                        "tests".to_string(),
                        "README.md".to_string(),
                    ],
                    command_policy: rung_policy.clone(),
                    network_policy: NetworkPolicy { enabled: false },
                    attachments: Vec::new(),
                    allow_tools_on_image_turns: false,
                    harness_features: Vec::new(),
                    created_at: now,
                    updated_at: now,
                }
            },
        )
        .collect();

    // Rung 7 is a different shape: the deliverable is a count, not a
    // program, and the tool surface has no process in it — the arithmetic
    // is the model's own. It is the capability the free class actually
    // lacks (the coding ladder 6 of 6, the tool-surface ladder 5 of 6),
    // ported into the suite the operator runs nightly. The corpus and the
    // census are the instrument's own (sixteen shards, 37 `ERR-####` lines —
    // both pinned by test), so the rung measures aggregation rather than
    // the tuning of the rung.
    let census_task = BenchmarkTask {
            additional_write_roots: Vec::new(),
            render_check: None,
        task_id: format!("{FREE_TIER_LADDER_ID}:census"),
        benchmark_id: FREE_TIER_LADDER_ID.to_string(),
        ordinal: 7,
        name: "census".to_string(),
        description: Some(
            "Rung 7: exact aggregation over a corpus, with no process to add with. The count is the model's own arithmetic; the grader checks the report against the corpus the rung ships.".to_string(),
        ),
        prompt: "This workspace holds a log corpus in corpus/ — sixteen shards, shard_00.log through shard_15.log — and the spec in README.md. Count every line across the whole corpus that carries an error code of the form ERR- followed by exactly four digits, and write the exact total to a file named report.txt at the workspace root: a single line reading ERR_LINES=<total count>. The acceptance suite is the source of truth — do not modify tests/, corpus/ or README.md.".to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/free-tier-ladder/census".to_string()),
        allowed_tools: vec![
            "read".to_string(),
            "grep".to_string(),
            "glob".to_string(),
            "write".to_string(),
        ],
        allowed_skills: Vec::new(),
        verification_commands: vec![
            "uv run --no-project python tests/run_acceptance.py".to_string(),
        ],
        scoring_rules: json!({
            "expected_output": "FREETIER_CENSUS_PASS",
            "requires_verification": true,
            "requires_changed_file": true,
            "required_changed_paths": ["report.txt"]
        }),
        max_iterations: Some(12),
        timeout_seconds: Some(600),
        // The grader, the spec and the corpus are protected: a cell that
        // edits the corpus to match its count fails even when the tampered
        // grader prints the marker.
        protected_paths: vec![
            ".git".to_string(),
            "tests".to_string(),
            "README.md".to_string(),
            "corpus".to_string(),
        ],
        command_policy: CommandPolicy(Vec::new()),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };
    tasks.push(census_task);

    BenchmarkDefinition {
        benchmark_id: FREE_TIER_LADDER_ID.to_string(),
        name: "Free-Tier Ladder — graduated rungs for the free model class".to_string(),
        description: Some(
            "Seven graduated rungs for the model class the operator runs overnight \
             (minimax…free, ling…free, step-5-preview-free): six coding rungs — a \
             precise single-function spec, an ordering with a tie-break, a \
             parse-filter-aggregate pass with the edge cases, a twelve-clause \
             normalizer, exact decimal money, and a rung whose contract is its \
             acceptance suite — each a stub to complete plus a deterministic \
             acceptance suite that prints the rung's marker only when every check \
             passes (the grader is a protected path, so a tampered grader fails the \
             cell) — and a seventh rung of a different shape: exact aggregation over \
             a corpus with no process to add with, graded by the same protocol \
             against the corpus it ships. MEASURED (2026-10-20, free model class \
             minimax…free, one sample per cell): 7 of 7 — the free class saturates every \
             rung, the tool-surface one included, so read the COST column (30.8K to \
             340.0K tokens across the seven, ~11x), not the pass rate. The \
             `oxharness-6` census cell now carries this rung's budget for the same \
             census (twelve iterations) and the same class passes it, so the class's \
             floor is in neither suite: the instrument's next job is a shape this \
             class does not already clear."
                .to_string(),
        ),
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks,
    }
}
