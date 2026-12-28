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
                name = is_allowed_scalar_function(Dialect::MySql, std::slice::from_ref(&lower))
                    .then_some((lower, token.span.start));
                spaced = false;
            }
            Token::LParen => {
                if let Some((function, location)) = name.take()
                    && spaced
                {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedFunction,
                        location,
                        format!("write '(' directly after '{function}'"),
                    ));
                }
            }
            _ => name = None,
        }
    }
    Ok(())
}
