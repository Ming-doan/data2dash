use tracing::{Level, Subscriber, level_filters::LevelFilter};
use tracing_subscriber::{
    EnvFilter, filter::filter_fn, fmt::MakeWriter, layer::SubscriberExt, util::SubscriberInitExt,
};

/// JSON logs on standard output, at the levels of `D2D_LOG`.
pub fn init() {
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .parse_lossy(std::env::var("D2D_LOG").unwrap_or_default());
    subscriber(filter, std::io::stdout).init();
}

pub fn subscriber<W>(filter: EnvFilter, writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(|event| {
            *event.level() <= most_detailed(event.target())
        }))
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .flatten_event(true)
                .with_writer(writer),
        )
}

/// The most detailed level that `target` may write, whatever `D2D_LOG` says.
fn most_detailed(target: &str) -> Level {
    if target.starts_with("data2dash") {
        Level::TRACE
    } else if target.starts_with("sqlx_postgres::options::parse") {
        // It warns about a mistyped option in the database URL and quotes the value.
        Level::ERROR
    } else {
        // Libraries write request bodies, messages and logins at the debug and trace levels.
        Level::INFO
    }
}
