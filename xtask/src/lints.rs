//! The lint policy lives in the root `Cargo.toml`; the greenfield and wine workspaces carry
//! copies (a workspace reads only its own `[workspace.lints]`). The test keeps both tables equal.

/// The settings of one `[workspace.lints.*]` table in a manifest: its lines without comments or
/// blank lines, up to the next table.
fn lints_table(manifest: &str, table: &str) -> Vec<String> {
    manifest
        .lines()
        .skip_while(|l| l.trim() != table)
        .skip(1)
        .take_while(|l| !l.trim_start().starts_with('['))
        .map(|l| l.split('#').next().unwrap_or("").trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

fn clippy_table(manifest: &str) -> Vec<String> { lints_table(manifest, "[workspace.lints.clippy]") }
fn rust_table(manifest: &str) -> Vec<String> { lints_table(manifest, "[workspace.lints.rust]") }

#[cfg(test)]
mod tests {
    use super::{clippy_table, rust_table};

    #[test]
    fn lint_tables_match() {
        let root = crate::workspace_root();
        let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
        let want = clippy_table(&read("Cargo.toml"));
        assert!(!want.is_empty(), "the root Cargo.toml has no [workspace.lints.clippy]");
        let want_rust = rust_table(&read("Cargo.toml"));
        assert!(!want_rust.is_empty(), "the root Cargo.toml has no [workspace.lints.rust]");
        for copy in ["greenfield/Cargo.toml", "greenfield/wine/Cargo.toml"] {
            assert_eq!(clippy_table(&read(copy)), want, "{copy}: [workspace.lints.clippy] differs from the root's");
            assert_eq!(rust_table(&read(copy)), want_rust, "{copy}: [workspace.lints.rust] differs from the root's");
        }
    }

    #[test]
    fn reads_up_to_the_next_table() {
        let t = "[workspace.lints.clippy]\n# why\nall = \"warn\" # trailing\n\n[profile.dev]\nopt-level = 2\n";
        assert_eq!(clippy_table(t), ["all = \"warn\""]);
    }
}
