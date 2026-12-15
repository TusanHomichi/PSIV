//! The same list must be accepted when building and when probing a verifier.
//! Keep this file dependency-free so the build script can use it directly.

pub const MANIFEST: &str = "rust/psiv-native-verify/build-inputs.txt";

pub fn parse(input: &str) -> Result<Vec<&str>, String> {
    let mut names = Vec::new();
    for name in input.lines() {
        if name.split('/').any(|part| matches!(part, "" | "." | ".."))
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_/.".contains(&b))
        {
            return Err(format!("invalid build input: {name:?}"));
        }
        if names.last().is_some_and(|&last| last >= name) {
            return Err(format!("build inputs must be unique and sorted: {name}"));
        }
        names.push(name);
    }
    if !names.contains(&MANIFEST) {
        return Err(format!("build inputs lack {MANIFEST}"));
    }
    Ok(names)
}
