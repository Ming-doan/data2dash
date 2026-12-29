//! MySQL 8.4 and MariaDB 11.8 take some built-in names, such as `count`, `trim`
//! or `substr`, for a stored function when space stands before the `(`. The
//! rule covers every allow-listed name, so it does not depend on their lists.

use sqlparser::tokenizer::{Token, TokenWithSpan};

use crate::dialect::Dialect;
use crate::error::{ErrorCode, GuardError};
use crate::functions::is_allowed_scalar_function;

/// Refuses space, or a removed comment, between a function name and its `(`.
pub(crate) fn check_call_spacing(tokens: &[TokenWithSpan]) -> Result<(), GuardError> {
    let mut name = None;
    let mut spaced = false;
    for token in tokens {
        match &token.token {
            Token::Whitespace(_) => spaced = true,
            Token::Word(word) => {
                let lower = word.value.to_ascii_lowercase();
                // `CAST` is syntax and not on the list, but a stored function
                // can have its name.
                name = (lower == "cast"
                    || is_allowed_scalar_function(Dialect::MySql, std::slice::from_ref(&lower)))
                .then_some((lower, token.span.start));
                spaced = false;
            }
            Token::LParen => {
                if let Some((function, location)) = name.take()
                    && spaced
                {
                    let detail = if function == "interval" {
                        "do not put space before '(' here; for a date, write the amount without \
                         parentheses, as in INTERVAL 1 + 1 DAY"
                            .to_string()
                    } else {
                        format!("write '(' directly after '{function}'")
                    };
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedFunction,
                        location,
                        detail,
                    ));
                }
            }
            _ => name = None,
        }
    }
    Ok(())
}
