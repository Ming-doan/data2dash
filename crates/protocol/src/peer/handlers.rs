use std::collections::HashMap;

use futures_util::{FutureExt, future::BoxFuture};
use serde_json::value::{RawValue, to_raw_value};

use super::{
    answers::Answers,
    incoming::{Incoming, RawIncoming},
};
use crate::request::{Failure, Request};

type Answer = Result<Box<RawValue>, Failure>;
type Handler = Box<dyn Fn(Box<RawValue>, RawIncoming) -> BoxFuture<'static, Answer> + Send + Sync>;

/// The request kinds that a side answers. Each feature builds its own `Handlers`, and one place
/// merges them.
#[derive(Default)]
pub struct Handlers {
    by_kind: HashMap<&'static str, Handler>,
    answers: Answers,
}

impl Handlers {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the handler of one kind.
    ///
    /// # Panics
    ///
    /// When the kind has a handler already.
    pub fn on<R, F, W>(mut self, handler: F) -> Self
    where
        R: Request,
        F: Fn(R, Incoming<R>) -> W + Send + Sync + 'static,
        W: Future<Output = Result<R::Answer, Failure>> + Send + 'static,
    {
        self.add(
            R::KIND,
            Box::new(move |params, incoming| {
                let work = serde_json::from_str(params.get())
                    .map(|request| handler(request, Incoming::new(incoming)));
                async move {
                    let answer = work
                        .map_err(|_| Failure::new(Failure::INVALID_REQUEST, "unknown parameters"))?
                        .await?;
                    to_raw_value(&answer)
                        .map_err(|_| Failure::new(Failure::INTERNAL, "the answer is not JSON"))
                }
                .boxed()
            }),
        );
        self
    }

    /// Takes the handlers of another feature.
    ///
    /// # Panics
    ///
    /// When both have a handler for the same kind.
    pub fn merge(mut self, other: Self) -> Self {
        for (kind, handler) in other.by_kind {
            self.add(kind, handler);
        }
        self
    }

    fn add(&mut self, kind: &'static str, handler: Handler) {
        let known = self.by_kind.insert(kind, handler);
        assert!(known.is_none(), "two handlers for the kind {kind}");
    }

    pub(super) async fn answer(
        &self,
        kind: &str,
        params: Box<RawValue>,
        incoming: RawIncoming,
    ) -> Answer {
        let Some((kind, handler)) = self.by_kind.get_key_value(kind) else {
            return Err(Failure::new(
                Failure::UNKNOWN_KIND,
                "this version does not know the request",
            ));
        };
        match incoming.idempotency_key {
            Some(key) => {
                let work = || handler(params, incoming);
                self.answers.once((kind, key), work).await
            }
            None => handler(params, incoming).await,
        }
    }
}
