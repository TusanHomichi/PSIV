//! Token trees and info strings the documentation scan must survive: a `#`
//! followed by a closing bracket (`[#]`, `[#!]` in a macro body) is no
//! attribute, and an info string whose braces close before they open is not
//! Rust (Rustdoc rejects it: `unexpected character '}'`).

use psiv_check::float_guard::{Example, examples};

fn found(source: &str) -> Vec<(String, Vec<usize>)> {
    examples(source)
        .expect("the scan succeeds")
        .into_iter()
        .map(|Example { source, lines }| (source, lines))
        .collect()
}

#[test]
fn a_pound_before_a_closing_bracket_is_not_an_attribute() {
    for source in ["[#]", "[#!]", "m!([#]);", "m!([#!]);"] {
        assert_eq!(found(source), Vec::new(), "{source:?}");
    }
}

/// The documentation after `[#]` is still read: the bracket closes no
/// attribute, so the scan must not swallow the tokens up to a later `]`.
#[test]
fn documentation_after_a_bare_pound_is_still_scanned() {
    let source = "macro_rules! m { () => { [#] } }\n\
                  /// ```\n\
                  /// let x = 1.0;\n\
                  /// ```\n\
                  const A: [[u8; 1]; 1] = [[0]];\n";
    assert_eq!(found(source), vec![("let x = 1.0;\n".to_owned(), vec![3])]);
    let inner = source.replace("[#]", "[#!]");
    assert_eq!(found(&inner), vec![("let x = 1.0;\n".to_owned(), vec![3])]);
}

#[test]
fn braces_that_close_before_they_open_are_not_rust() {
    for info in ["rust }{", "rust }", "}{ rust"] {
        let source = format!("/// ```{info}\n/// let x = 1.5;\n/// ```\npub fn f() {{}}\n");
        assert_eq!(found(&source), Vec::new(), "{info:?}");
    }
    // A balanced group is still read past.
    let source = "/// ```rust{.a}\n/// let x = 1.5;\n/// ```\npub fn f() {}\n";
    assert_eq!(found(source).len(), 1);
}

/// Several blocks in one comment, with text between them: each block's lines
/// map back to the source lines they came from.
#[test]
fn every_block_of_one_comment_maps_to_its_own_lines() {
    let source = "//! Intro.\n\
                  //!\n\
                  //! ```\n\
                  //! let a = 1;\n\
                  //! let b = 2;\n\
                  //! ```\n\
                  //!\n\
                  //! Between.\n\
                  //!\n\
                  //! ```\n\
                  //! let c = 3;\n\
                  //! ```\n\
                  //!\n\
                  //!     let d = 4;\n";
    assert_eq!(
        found(source),
        vec![
            ("let a = 1;\nlet b = 2;\n".to_owned(), vec![4, 5]),
            ("let c = 3;\n".to_owned(), vec![11]),
            ("let d = 4;\n".to_owned(), vec![14]),
        ]
    );
}
