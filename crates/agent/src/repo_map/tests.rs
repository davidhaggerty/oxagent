use super::*;
use tempfile::tempdir;

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

#[test]
fn extracts_symbols_per_language() {
    let symbols = extract_symbols(
        "src/lib.rs",
        "use std::fs;\n\npub fn run(&self) {}\npub(crate) struct Agent {}\nasync fn fetch() {}\nmod inner;\nimpl Agent {}\n// fn commented() {}\nconst MAX: usize = 1;\n",
    );
    let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["run", "Agent", "fetch", "inner", "Agent"]);
    assert_eq!(symbols[0].line, 3);
    assert_eq!(symbols[1].line, 4);

    let python = extract_symbols(
        "main.py",
        "import os\n\ndef run_app(config):\n    pass\n\nclass Handler:\n    pass\n\nasync def fetch():\n    pass\n\n# def dead():\n",
    );
    let names: Vec<&str> = python.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["run_app", "Handler", "fetch"]);

    let go = extract_symbols(
        "main.go",
        "package main\n\nfunc main() {}\nfunc (s *Server) Handle() {}\ntype Config struct{}\n",
    );
    let names: Vec<&str> = go.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["main", "Handle", "Config"]);
}

#[test]
fn test_only_sources_are_not_scanned() {
    // Test-only sources are not navigation targets. Scanned like any other
    // file they rank into the map and displace real API surface inside the
    // char budget — on a repo with inline test modules the map spent most of
    // its budget naming test functions.
    let dir = tempdir().unwrap();
    write(dir.path(), "src/lib.rs", "pub fn real() {}\n");
    write(dir.path(), "src/tests.rs", "pub fn helper() {}\n");
    write(dir.path(), "tests/integration.rs", "pub fn scenario() {}\n");
    write(
        dir.path(),
        "src/app.test.ts",
        "export function thing() {}\n",
    );
    write(dir.path(), "src/main_test.go", "package main\n");
    write(
        dir.path(),
        "src/test_helpers.py",
        "def build():\n    pass\n",
    );

    let mut out = Vec::new();
    collect_source_paths(dir.path(), 0, &mut out).unwrap();
    let scanned: Vec<String> = out
        .iter()
        .map(|path| relative_display(dir.path(), path))
        .collect();
    assert_eq!(scanned, vec!["src/lib.rs".to_string()]);
}

#[test]
fn rust_cfg_test_module_bodies_are_not_symbols() {
    // An inline `#[cfg(test)] mod tests` is test code. Its `fn`s outranked
    // real definitions on the reference graph because tests reference the
    // code they cover, so the map led with fixture names instead of API.
    let symbols = extract_symbols(
        "src/engine.rs",
        "pub struct Engine;\n\
         #[cfg(test)]\n\
         mod tests {\n\
         \x20   fn engine_parses_a_wide_fixture() {}\n\
         \x20   fn engine_reports_the_offset() {}\n\
         }\n\
         pub fn build() {}\n",
    );
    let names: Vec<&str> = symbols.iter().map(|symbol| symbol.name.as_str()).collect();
    assert_eq!(names, vec!["Engine", "build"]);

    // A nested `impl` or inner `mod` must not end the module early — the
    // extent is tracked by brace depth, not by indentation or the next
    // top-level item.
    let nested = extract_symbols(
        "src/deep.rs",
        "pub fn outer() {}\n\
         #[cfg(test)]\n\
         mod tests {\n\
         \x20   use super::*;\n\
         \x20   impl Engine {\n\
         \x20       fn helper_inside_impl() {}\n\
         \x20   }\n\
         \x20   mod helpers {\n\
         \x20       fn helper_inside_inner_mod() {}\n\
         \x20   }\n\
         }\n\
         pub fn after() {}\n",
    );
    let names: Vec<&str> = nested.iter().map(|symbol| symbol.name.as_str()).collect();
    assert_eq!(names, vec!["outer", "after"]);

    // A `mod tests;` declaration keeps its body in another file, so the
    // suppression must not leak into the code that follows it.
    let declared = extract_symbols(
        "src/split.rs",
        "#[cfg(test)]\nmod tests;\npub fn real() {}\n",
    );
    let names: Vec<&str> = declared.iter().map(|symbol| symbol.name.as_str()).collect();
    assert_eq!(names, vec!["real"]);
}

#[test]
fn extracts_symbols_from_the_extended_language_set() {
    let cases: &[(&str, &str, &[&str])] = &[
        (
            "net.swift",
            "import Foundation\n\npublic func fetchData() -> [String] {\nstruct User: Codable {\nactor Store {\n",
            &["fetchData", "User", "Store"],
        ),
        (
            "app.kt",
            "package app\n\ndata class Point(val x: Int)\nfun main() {\nenum class Color { RED }\n",
            &["Point", "main", "Color"],
        ),
        (
            "web.php",
            "<?php\n\nfunction render(array $items): string {\nfinal class Router {\n",
            &["render", "Router"],
        ),
        (
            "worker.rb",
            "module Helpers\n  def process(items)\n  def self.clean(input)\nend\n",
            &["Helpers", "process", "clean"],
        ),
        (
            "deploy.sh",
            "#!/usr/bin/env bash\n\nfunction deploy() {\nbuild() {\n",
            &["deploy", "build"],
        ),
        (
            "ui.lua",
            "-- comment\nlocal M = {}\nfunction M.render(widget)\n",
            &["render"],
        ),
        (
            "main.scala",
            "package app\n\ncase class Point(x: Int)\nobject Main extends App {\ndef run(): Unit = ()\n",
            &["Point", "Main", "run"],
        ),
        (
            "repo.dart",
            "abstract class Repository {\nenum Color { red, green }\n",
            &["Repository", "Color"],
        ),
        (
            "app.cs",
            "namespace App.Core {\npublic class Program {\n",
            &["Core", "Program"],
        ),
        (
            "types.ts",
            "export abstract class Service {\nexport enum Kind { A }\ndeclare namespace Globals {\nexport function api(): void;\n",
            &["Service", "Kind", "Globals", "api"],
        ),
    ];
    for (rel, content, expected) in cases {
        let symbols = extract_symbols(rel, content);
        let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, *expected, "{rel}");
    }
}

#[test]
fn lua_and_shell_comments_are_skipped() {
    let symbols = extract_symbols(
        "init.lua",
        "-- function hidden()\nlocal function visible()\n",
    );
    let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["visible"]);

    let shell = extract_symbols("run.sh", "# function also_hidden()\nparse_args() {\n");
    let names: Vec<&str> = shell.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["parse_args"]);
}

#[test]
fn ranking_puts_cross_referenced_files_first() {
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        "lib.rs",
        "pub fn helper() {}\npub struct Engine {}\n",
    );
    write(
        dir.path(),
        "app.rs",
        "fn main() { helper(); let _ = Engine {}; }\n",
    );
    write(dir.path(), "unrelated.rs", "fn isolated() {}\n");
    let map = build_repo_map_for_task(dir.path(), "", &[]).unwrap();
    // app.rs references lib.rs's symbols; lib.rs must rank above the
    // unreferenced unrelated.rs in the map output.
    let lib_pos = map.find("lib.rs").unwrap_or(usize::MAX);
    let unrelated_pos = map.find("unrelated.rs").unwrap_or(usize::MAX);
    assert!(
        lib_pos < unrelated_pos,
        "referenced file must rank above unreferenced: {map}"
    );
    assert!(map.contains("helper"), "{map}");
    assert!(map.contains("Engine"), "{map}");
}

#[test]
fn map_is_bounded_and_skips_generated_dirs() {
    let dir = tempdir().unwrap();
    write(dir.path(), "src/a.rs", "pub fn alpha() {}\n");
    write(dir.path(), "target/debug/b.rs", "pub fn beta() {}\n");
    write(
        dir.path(),
        "node_modules/c/index.js",
        "export function gamma() {}\n",
    );
    write(dir.path(), ".hidden/d.rs", "pub fn delta() {}\n");
    let map = build_repo_map_for_task(dir.path(), "", &[]).unwrap();
    assert!(map.contains("alpha"));
    assert!(!map.contains("beta"));
    assert!(!map.contains("gamma"));
    assert!(!map.contains("delta"));
    assert!(map.len() <= MAX_REPO_MAP_CHARS);
}

#[test]
fn empty_workspace_has_no_map() {
    let dir = tempdir().unwrap();
    write(dir.path(), "notes.txt", "no source here\n");
    assert!(build_repo_map_for_task(dir.path(), "", &[]).is_none());
}

/// PC-11 part 4: the map LEADS with the task-matching slice. `core_engine`
/// is the global PageRank leader (referenced from three files);
/// `gizmo_handler` is a near-unreferenced tail symbol. A task naming the
/// gizmo must promote the gizmo slice above the global leader, while the
/// taskless build keeps the global order.
#[test]
fn task_text_promotes_the_matching_slice_to_the_front() {
    let dir = tempdir().unwrap();
    write(dir.path(), "src/core.rs", "pub fn core_engine() {}\n");
    write(dir.path(), "src/gizmo.rs", "pub fn gizmo_handler() {}\n");
    for name in ["a", "b", "c"] {
        write(
            dir.path(),
            &format!("src/use_{name}.rs"),
            "fn filler() { core_engine(); }\n",
        );
    }

    // Global order unchanged when there is no task: the referenced core
    // file leads.
    let global = build_repo_map_for_task(dir.path(), "", &[]).unwrap();
    let core_pos = global.find("src/core.rs").unwrap_or(usize::MAX);
    let gizmo_pos = global.find("src/gizmo.rs").unwrap_or(usize::MAX);
    assert!(
        core_pos < gizmo_pos,
        "global ranking still leads with the referenced file: {global}"
    );

    // The task promotes the matching slice ahead of the global leader.
    let tasked =
        build_repo_map_for_task(dir.path(), "fix the gizmo_handler in src/gizmo.rs", &[]).unwrap();
    let core_pos = tasked.find("src/core.rs").unwrap_or(usize::MAX);
    let gizmo_pos = tasked.find("src/gizmo.rs").unwrap_or(usize::MAX);
    assert!(
        gizmo_pos < core_pos,
        "the task-named slice must lead: {tasked}"
    );
}

/// PC-11 part 4: changed (dirty) files get the same promotion — the
/// compact changed-file slice leads even when no task token matches.
#[test]
fn changed_files_are_promoted_into_the_leading_slice() {
    let dir = tempdir().unwrap();
    write(dir.path(), "src/core.rs", "pub fn core_engine() {}\n");
    write(dir.path(), "src/wip.rs", "pub fn work_in_progress() {}\n");
    write(
        dir.path(),
        "src/other.rs",
        "fn filler() { core_engine(); }\n",
    );

    let changed = vec!["src/wip.rs".to_string()];
    let map = build_repo_map_for_task(dir.path(), "", &changed).unwrap();
    let wip_pos = map.find("src/wip.rs").unwrap_or(usize::MAX);
    let core_pos = map.find("src/core.rs").unwrap_or(usize::MAX);
    assert!(
        wip_pos < core_pos,
        "the changed file must lead the map: {map}"
    );
}

/// PC-11 part 4: the scan cache must invalidate when the workspace
/// changes — a newly added source file appears in the map without any
/// manual cache clear, and its stats change the fingerprint.
#[test]
fn scan_cache_invalidates_when_the_workspace_changes() {
    let dir = tempdir().unwrap();
    write(dir.path(), "src/first.rs", "pub fn first_symbol() {}\n");
    let before = build_repo_map_for_task(dir.path(), "", &[]).unwrap();
    assert!(before.contains("first_symbol"), "{before}");
    assert!(!before.contains("second_symbol"));

    // A new source file: the stat fingerprint changes (new path), so the
    // cached ranking must be rebuilt to include it.
    write(dir.path(), "src/second.rs", "pub fn second_symbol() {}\n");
    let after = build_repo_map_for_task(dir.path(), "", &[]).unwrap();
    assert!(
        after.contains("second_symbol"),
        "the cache must invalidate on workspace change: {after}"
    );
}

#[test]
fn scan_total_bytes_cap_bounds_the_hot_path() {
    // The scan runs on every context build; the cumulative byte cap must
    // bound the I/O even when per-file and per-count caps are satisfied.
    // 25 files x ~468 KiB = 11.7 MB > MAX_SCAN_TOTAL_BYTES (8 MiB), so
    // the sorted scan stops at the 17th file (~7.96 MB <= 8 MiB; the
    // 18th would exceed). Per-file cap (512 KiB) is satisfied throughout.
    let dir = tempdir().unwrap();
    let line = "pub fn alpha() {}\n".repeat(26_000);
    for i in 0..25 {
        write(
            dir.path(),
            &format!("mod{i}/m.rs"),
            &format!("pub fn symbol_{i}() {{}}\n{}", line),
        );
    }
    let files = scan_files(dir.path()).expect("files must scan");
    assert_eq!(
        files.len(),
        17,
        "the cumulative byte cap must stop the scan at 17 files (~7.96 MB)"
    );
    // The map still renders from what was scanned.
    let map = build_repo_map_for_task(dir.path(), "", &[]).unwrap();
    assert!(map.starts_with("Repository Map"));
}

#[test]
fn char_cap_truncates_long_maps() {
    let dir = tempdir().unwrap();
    for i in 0..40 {
        write(
            dir.path(),
            &format!("mod{i}/m.rs"),
            (0..20)
                .map(|j| format!("pub fn symbol_{i}_{j}() {{}}\n"))
                .collect::<String>()
                .as_str(),
        );
    }
    let map = build_repo_map_for_task(dir.path(), "", &[]).unwrap();
    assert!(map.len() <= MAX_REPO_MAP_CHARS);
    assert!(map.starts_with("Repository Map"));
}
