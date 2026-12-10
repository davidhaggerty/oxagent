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
    ABYSSAL_BLOOM_ID, CLOCKWORK_CASCADE_ID, DEFAULT_BENCHMARK_MAX_ITERATIONS,
    HARMONIC_WONDERLAND_ID, HUMAN_REVIEW_RULE, JADE_PAGODA_GARDEN_ID, LONG_HORIZON_AGENTIC_ID,
    OXMARK_14_ID,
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
                    turn_text_char_cap: None,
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
            turn_text_char_cap: None,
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

fn visual_showcase_command_policy() -> CommandPolicy {
    use shared::command_policy::{CommandRule, CommandWorkspaceAccess};

    CommandPolicy(vec![
        CommandRule::new(
            "node",
            Vec::<String>::new(),
            CommandWorkspaceAccess::ReadWrite,
            120,
        ),
        // `python` and `python3` are the same interpreter under two names on
        // most hosts; a cell that types the bare name is denied for a spelling
        // difference, which reads as "running code is not allowed here".
        CommandRule::new(
            "python",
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
    ])
}

/// Jade Pagoda — Sunlit Voxel Garden: a visual showcase that is looked at
/// rather than graded.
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
    let now = Utc::now();

    let task = BenchmarkTask {
        additional_write_roots: Vec::new(),
        // Record-only render check: the page is loaded in a headless browser
        // and any uncaught error or blank frame is sent back to the model as a
        // nudge, so a page that dies on load is named — and, while budget
        // remains, fixed — before the operator opens it. Nothing is exempt from
        // the DNS seal: the library is vendored in the cell, so the page has no
        // external dependency for the check to resolve.
        turn_text_char_cap: None,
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

- `vendor/three.module.js` — three.js **r187**, the pinned build.
- `vendor/three.core.js` — the core module `three.module.js` re-exports; both
  files stay in `vendor/`.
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
- Do not edit, move, or "upgrade" the vendored library; import it exactly as the import map above shows. A different three.js version than r187 changes the API surface the check loads. The build is two files — `three.module.js` re-exports `three.core.js` — so both stay in `vendor/`: moving or deleting either one leaves the page blank.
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
            // A page is judged by eye, so the still from `render_check` has to
            // be viewable: without it a model reverse-engineers its own file
            // with a script instead of looking at it. `clockwork-cascade`
            // carries the same pair; the art cells that can see their frame
            // spend their turns building, not diagnosing.
            "view_image".to_string(),
        ],
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: json!({ HUMAN_REVIEW_RULE: true }),
        max_iterations: Some(280),
        timeout_seconds: Some(5400),
        protected_paths: vec![".git".to_string()],
        command_policy: visual_showcase_command_policy(),
        network_policy: NetworkPolicy { enabled: false },
        attachments: Vec::new(),
        // The render still arrives as an image turn; a cell that cannot call a
        // tool on that turn can look but not fix.
        allow_tools_on_image_turns: true,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };

    BenchmarkDefinition {
        benchmark_id: JADE_PAGODA_GARDEN_ID.to_string(),
        name: r#"Jade Pagoda — Sunlit Voxel Garden"#.to_string(),
        description: Some(r#"Bright, Chinese-inspired voxel pagoda and blossom-garden diorama. One standalone orbitable HTML page, human-reviewed for visual quality: spring daylight, 青绿 jade roofs, 朱红 coral timber, blossom, koi and turquoise water — with room for the model's own 神来之笔 signature detail. The lab's only pagoda suite."#.to_string()),
        version: 2,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![task],
    }
}

/// A procedural kinetic sculpture assessed by human review, with a sealed browser check.
pub fn clockwork_cascade_benchmark() -> BenchmarkDefinition {
    const NAME: &str = "Clockwork Cascade — Procedural Kinetic Sculpture";
    let now = Utc::now();
    BenchmarkDefinition {
        benchmark_id: CLOCKWORK_CASCADE_ID.to_string(),
        name: NAME.to_string(),
        description: Some("Build an animated Three.js marble machine; human review assesses spatial and mechanical coherence, motion, and artistic direction.".to_string()),
        version: 2,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            task_id: format!("{CLOCKWORK_CASCADE_ID}:procedural_kinetic_sculpture"),
            benchmark_id: CLOCKWORK_CASCADE_ID.to_string(),
            ordinal: 1,
            name: "procedural_kinetic_sculpture".to_string(),
            description: Some("Author a continuous marble circuit in clockwork-cascade.html.".to_string()),
            prompt: include_str!("../../../prompts/clockwork-cascade.md").trim_end().to_string(),
            fixture_kind: "workspace".to_string(),
            fixture_ref: Some(format!("fixtures/{CLOCKWORK_CASCADE_ID}")),
            allowed_tools: ["read", "grep", "glob", "edit", "write", "todo", "process_exec", "render_check", "view_image"]
                .map(str::to_string)
                .to_vec(),
            allowed_skills: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: json!({ HUMAN_REVIEW_RULE: true }),
            max_iterations: Some(280),
            timeout_seconds: Some(5400),
            protected_paths: vec![".git".to_string(), "vendor".to_string()],
            command_policy: visual_showcase_command_policy(),
            network_policy: NetworkPolicy { enabled: false },
            additional_write_roots: Vec::new(),
            attachments: Vec::new(),
            allow_tools_on_image_turns: true,
            harness_features: Vec::new(),
            turn_text_char_cap: None,
            render_check: Some(RenderCheckConfig {
                max_nudges: 1,
                files: vec!["clockwork-cascade.html".to_string()],
                allow_hosts: Vec::new(),
            }),
            created_at: now,
            updated_at: now,
        }],
    }
}

/// A procedural underwater ecosystem assessed by human review, with a sealed browser check.
pub fn abyssal_bloom_benchmark() -> BenchmarkDefinition {
    const NAME: &str = "Abyssal Bloom — Bioluminescent Ecosystem";
    let now = Utc::now();
    BenchmarkDefinition {
        benchmark_id: ABYSSAL_BLOOM_ID.to_string(),
        name: NAME.to_string(),
        description: Some("Build an explorable Three.js reef; human review assesses procedural artistry, ecological behavior, and interaction.".to_string()),
        version: 2,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            task_id: format!("{ABYSSAL_BLOOM_ID}:bioluminescent_ecosystem"),
            benchmark_id: ABYSSAL_BLOOM_ID.to_string(),
            ordinal: 1,
            name: "bioluminescent_ecosystem".to_string(),
            description: Some("Build an interactive, living underwater scene in abyssal-bloom.html.".to_string()),
            prompt: include_str!("../../../prompts/abyssal-bloom.md").trim_end().to_string(),
            fixture_kind: "workspace".to_string(),
            fixture_ref: Some(format!("fixtures/{ABYSSAL_BLOOM_ID}")),
            allowed_tools: ["read", "grep", "glob", "edit", "write", "todo", "process_exec", "render_check", "view_image"]
                .map(str::to_string)
                .to_vec(),
            allowed_skills: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: json!({ HUMAN_REVIEW_RULE: true }),
            max_iterations: Some(280),
            timeout_seconds: Some(5400),
            protected_paths: vec![".git".to_string(), "vendor".to_string()],
            command_policy: visual_showcase_command_policy(),
            network_policy: NetworkPolicy { enabled: false },
            additional_write_roots: Vec::new(),
            attachments: Vec::new(),
            allow_tools_on_image_turns: true,
            harness_features: Vec::new(),
            turn_text_char_cap: None,
            render_check: Some(RenderCheckConfig {
                max_nudges: 1,
                files: vec!["abyssal-bloom.html".to_string()],
                allow_hosts: Vec::new(),
            }),
            created_at: now,
            updated_at: now,
        }],
    }
}

/// A procedural musical fantasy world assessed by human review, with a sealed browser check.
pub fn harmonic_wonderland_benchmark() -> BenchmarkDefinition {
    const NAME: &str = "Harmonic Wonderland — Musical Exploration";
    let now = Utc::now();
    BenchmarkDefinition {
        benchmark_id: HARMONIC_WONDERLAND_ID.to_string(),
        name: NAME.to_string(),
        description: Some("Build an original musical exploration game around a lead character the model authors itself; human review assesses creative identity, responsive movement, and how player choices shape sound and visuals.".to_string()),
        version: 5,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            task_id: format!("{HARMONIC_WONDERLAND_ID}:musical_fantasy_world"),
            benchmark_id: HARMONIC_WONDERLAND_ID.to_string(),
            ordinal: 1,
            name: "musical_fantasy_world".to_string(),
            description: Some("Build a playable musical exploration game in harmonic-wonderland.html.".to_string()),
            prompt: include_str!("../../../prompts/harmonic-wonderland.md").trim_end().to_string(),
            fixture_kind: "workspace".to_string(),
            fixture_ref: Some("fixtures/harmonic-wonderland".to_string()),
            allowed_tools: ["read", "grep", "glob", "edit", "write", "todo", "process_exec", "render_check", "view_image"]
                .map(str::to_string)
                .to_vec(),
            allowed_skills: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: json!({ HUMAN_REVIEW_RULE: true }),
            max_iterations: Some(280),
            timeout_seconds: Some(5400),
            protected_paths: vec![".git".to_string(), "vendor".to_string()],
            command_policy: visual_showcase_command_policy(),
            network_policy: NetworkPolicy { enabled: false },
            additional_write_roots: Vec::new(),
            attachments: Vec::new(),
            allow_tools_on_image_turns: true,
            harness_features: Vec::new(),
            turn_text_char_cap: None,
            render_check: Some(RenderCheckConfig {
                max_nudges: 1,
                files: vec!["harmonic-wonderland.html".to_string()],
                allow_hosts: Vec::new(),
            }),
            created_at: now,
            updated_at: now,
        }],
    }
}
