//! Portable path helpers for joining repository-relative `/` paths onto
//! canonicalized bases (including verbatim Windows `\\?\...` paths).

use std::path::{Component, Path, PathBuf};

/// Join `rel` onto `base` component-by-component so verbatim Windows paths
/// (`\\?\...`) never inherit `/` separators or unresolved `..` segments.
#[must_use]
pub fn join_rel(base: &Path, rel: impl AsRef<Path>) -> PathBuf {
    let rel = rel.as_ref();
    if rel.is_absolute() {
        return rel.to_path_buf();
    }
    let mut out = base.to_path_buf();
    for component in rel.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::Prefix(_) => return rel.to_path_buf(),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_rel_normalizes_separators_dots_and_preserves_absolute_paths() {
        let base = Path::new("repo").join("root");
        assert_eq!(
            join_rel(&base, "oracle/ram_map.tsv"),
            base.join("oracle").join("ram_map.tsv")
        );
        assert_eq!(
            join_rel(&base, "oracle/./unused/../ram_map.tsv"),
            base.join("oracle").join("ram_map.tsv")
        );
        let abs = std::path::absolute(Path::new("psiv-abs-target")).unwrap();
        assert_eq!(join_rel(&base, &abs), abs);
    }
}
