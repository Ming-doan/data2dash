mod support;

use std::time::Duration;

use axum::http::StatusCode;
use data2dash_server::{app, db};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

/// Forwards a local port to the database, so that a test can cut and repair the way to it.
struct Link {
    port: u16,
    cut: CancellationToken,
}

impl Link {
    async fn open(port: u16, database: (String, u16)) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cut = CancellationToken::new();
        let token = cut.clone();
        tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    () = token.cancelled() => break,
                    Ok((mut client, _)) = listener.accept() => {
                        let database = database.clone();
                        connections.spawn(async move {
                            let mut server = TcpStream::connect(database).await.unwrap();
                            let _ = copy_bidirectional(&mut client, &mut server).await;
                        });
                    }
                }
            }
        });
        Self { port, cut }
    }
}

#[sqlx::test]
async fn alive_and_ready(db: PgPool) {
    let app = app::router(support::state(db));

    assert_eq!(
        support::get(&app, "/healthz").await.status(),
        StatusCode::OK
    );
    assert_eq!(support::get(&app, "/readyz").await.status(), StatusCode::OK);
}

#[sqlx::test]
async fn readiness_follows_the_database_without_a_restart(db: PgPool) {
    let options = db.connect_options();
    let database = (options.get_host().to_owned(), options.get_port());
    let link = Link::open(0, database.clone()).await;
    let through_link = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(1))
        .connect_lazy_with((*options).clone().host("127.0.0.1").port(link.port));
    let app = app::router(support::state(through_link));
    assert_eq!(support::get(&app, "/readyz").await.status(), StatusCode::OK);

    link.cut.cancel();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let down = support::get(&app, "/readyz").await;

    assert_eq!(down.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(support::json(down).await["code"], "database_unavailable");
    assert_eq!(
        support::get(&app, "/healthz").await.status(),
        StatusCode::OK
    );

    let _link = Link::open(link.port, database).await;

    assert_eq!(support::get(&app, "/readyz").await.status(), StatusCode::OK);
}

#[sqlx::test]
async fn a_server_starts_on_a_database_that_a_newer_one_changed(pool: PgPool) {
    sqlx::query(
        "INSERT INTO _sqlx_migrations \
         (version, description, success, checksum, execution_time) \
         VALUES (99990101000000, 'from a newer version', TRUE, ''::bytea, 0)",
    )
    .execute(&pool)
    .await
    .unwrap();

    db::migrate(&pool).await.unwrap();
}
