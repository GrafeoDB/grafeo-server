//! The stack a statement or RDF document runs on: a long text gets more.

use crate::error::ServiceError;
use crate::metrics::Language;

/// The most levels a text may have (see [`levels`]); one with more is refused.
// shortcut: counts every bracket, nested or not, so a flat text with more of them is refused too; drop this module once the engine has its own limits (grafeo 0.6.6).
const MAX_LEVELS: usize = 1 << 19;

/// The stack one level may take, with a margin over what grafeo 0.6.5 needs.
const LEVEL_STACK: usize = if cfg!(debug_assertions) { 8192 } else { 1280 };

/// The levels a `USE` and a comparison of Cypher count as.
const DEEP: usize = 5;

/// The stack of the runtime's threads.
const THREAD_STACK: usize = 2 << 20;

/// The most levels that run where they are, in half of the thread's stack.
const LEVELS_IN_PLACE: usize = THREAD_STACK / 2 / LEVEL_STACK;

/// Runs `run`, which hands `text` to the engine, on a thread with the stack that `text` may need.
///
/// # Errors
///
/// The error of `run`, or a refusal: of a text with too many levels, of a long procedure, and when
/// the system has no thread to give.
pub fn with_stack_for<T: Send>(
    text: &str,
    language: Language,
    run: impl FnOnce() -> Result<T, ServiceError> + Send,
) -> Result<T, ServiceError> {
    let levels = levels(text, language);
    if levels <= LEVELS_IN_PLACE {
        return run();
    }
    // A later CALL runs the body without its text, so the body has to fit an ordinary thread.
    let (what, most) = if creates_procedure(text) {
        ("a procedure", LEVELS_IN_PLACE)
    } else {
        ("a text", MAX_LEVELS)
    };
    if levels > most {
        return Err(ServiceError::BadRequest(format!(
            "the brackets and comparisons count as {levels} levels, and {what} may have {most}: \
             split it, or pass the values as parameters"
        )));
    }
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("long-statement".to_string())
            .stack_size(THREAD_STACK + levels * LEVEL_STACK)
            .spawn_scoped(scope, run)
            .map_err(|e| ServiceError::Unavailable(format!("no thread for a long text: {e}")))?
            .join()
            // A panic goes on as if `run` had run here.
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// An upper bound of how deep `text` nests: each level has a bracket, a `USE` or, in Cypher, a
/// comparison. Those in strings and comments count too, as what is one differs per language.
fn levels(text: &str, language: Language) -> usize {
    let bytes = text.as_bytes();
    let cypher = matches!(language, Language::Cypher);
    let in_name = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
    let level = |(at, byte): (usize, &u8)| {
        let before = at.checked_sub(1).and_then(|at| bytes.get(at));
        let after = bytes.get(at + 1);
        match byte {
            b'(' | b'[' | b'{' => 1,
            b'=' if cypher => DEEP,
            // `<=`, `>=` and `<>` count once, the arrows of a pattern not at all.
            b'<' if cypher && !matches!(after, Some(b'-' | b'=' | b'>')) => DEEP,
            b'>' if cypher && before != Some(&b'-') && after != Some(&b'=') => DEEP,
            b'u' | b'U'
                if bytes[at..].len() >= 3
                    && bytes[at..at + 3].eq_ignore_ascii_case(b"use")
                    && !in_name(before)
                    && !in_name(bytes.get(at + 3)) =>
            {
                DEEP
            }
            _ => 0,
        }
    };
    // The engine reads `ſ` as an `S` too.
    bytes.iter().enumerate().map(level).sum::<usize>() + DEEP * text.matches('ſ').count()
}

/// Whether `text` starts with `CREATE [OR REPLACE] PROCEDURE`, which keeps its body as text.
fn creates_procedure(text: &str) -> bool {
    let mut rest = after_blank(text);
    for word in ["create", "or", "replace"] {
        match rest.split_at_checked(word.len()) {
            Some((first, after)) if first.eq_ignore_ascii_case(word) => rest = after_blank(after),
            _ if word == "create" => return false,
            _ => {}
        }
    }
    // The engine takes the word in quotes too, where it may have escapes.
    rest.starts_with(['`', '"'])
        || rest
            .get(.."procedure".len())
            .is_some_and(|word| word.eq_ignore_ascii_case("procedure"))
}

/// `text` from its first character that is neither white space nor in a GQL comment.
fn after_blank(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let (comment, end) = if let Some(comment) = text.strip_prefix("/*") {
            (comment, "*/")
        } else if text.starts_with("//") || text.starts_with("--") {
            (text, "\n")
        } else {
            return text;
        };
        text = comment.split_once(end).map_or("", |(_, rest)| rest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_count_brackets_use_and_comparisons() {
        let cases = [
            ("RETURN 1", 0, 0),
            ("MATCH (a {k: [1]}) RETURN '(('", 5, 5),
            ("USE g use g uſe g", 3 * DEEP, 3 * DEEP),
            ("user reuse use_ us", 0, 0),
            ("(a)-->(b)<--(c)<-[r]-(d)", 5, 5),
            ("1 = 2 < 3 > 4", 0, 3 * DEEP),
            ("1 <> 2 <= 3 >= 4", 0, 3 * DEEP),
            ("<", 0, DEEP),
        ];
        for (text, gql, cypher) in cases {
            assert_eq!(levels(text, Language::Gql), gql, "{text}");
            assert_eq!(levels(text, Language::Cypher), cypher, "{text}");
        }
    }

    #[test]
    fn a_procedure_is_told_from_other_statements() {
        for text in [
            "CREATE PROCEDURE p() { RETURN 1 }",
            " /* a */ // b\n-- c\n/*/ d */ create\u{3000}or /**/ replace `Procedure` p()",
            "create/**/procedure p()",
            r#"CREATE OR REPLACE "proc\u0065dure" p()"#,
        ] {
            assert!(creates_procedure(text), "{text}");
        }
        for text in [
            "",
            "é",
            "/* CREATE PROCEDURE",
            "MATCH (a) RETURN 'CREATE PROCEDURE'",
            "CREATE (:Step {name: 'procedure'})",
            "CREATE NODE TYPE t",
            "CREATE GRAPH TYPE hospital { (Procedure {id INT64}) } // procedure",
            "CREATE OR REPLACE",
        ] {
            assert!(!creates_procedure(text), "{text}");
        }
    }

    /// The name of the thread that `text` runs on.
    fn thread_of(text: &str) -> Result<Option<String>, ServiceError> {
        with_stack_for(text, Language::Gql, || {
            Ok(std::thread::current().name().map(String::from))
        })
    }

    #[test]
    fn a_long_text_runs_on_its_own_thread() {
        let here = std::thread::current().name().map(String::from);
        assert_eq!(thread_of(&"[".repeat(LEVELS_IN_PLACE)).unwrap(), here);
        assert_eq!(
            thread_of(&"[".repeat(LEVELS_IN_PLACE + 1))
                .unwrap()
                .as_deref(),
            Some("long-statement")
        );

        // It has the stack that its levels take.
        fn take(levels: usize) -> usize {
            let frame = std::hint::black_box([0_u8; LEVEL_STACK / 2]);
            if levels == 0 {
                return 0;
            }
            take(levels - 1) + 1 + usize::from(frame[0])
        }
        let levels = 20_000;
        let taken = with_stack_for(&"[".repeat(levels), Language::Gql, || Ok(take(levels)));
        assert_eq!(taken.unwrap(), levels);
    }

    #[test]
    fn a_text_past_the_maximum_is_refused_before_it_runs() {
        for text in [
            "[".repeat(MAX_LEVELS + 1),
            format!("CREATE PROCEDURE p() {{ {} }}", "[".repeat(LEVELS_IN_PLACE)),
        ] {
            let refused = with_stack_for::<()>(&text, Language::Gql, || unreachable!());
            assert!(
                matches!(refused, Err(ServiceError::BadRequest(_))),
                "{refused:?}"
            );
        }
    }

    #[test]
    #[should_panic(expected = "as in place")]
    fn a_panic_goes_on_in_the_caller() {
        let _ = with_stack_for::<()>(&"[".repeat(20_000), Language::Gql, || panic!("as in place"));
    }
}
