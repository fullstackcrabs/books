#![allow(dead_code)]

use laravel::db;
use laravel::foundation::Application;
use laravel::str;
use laravel::testing::MakesConsoleRequests;

pub async fn admin_execute(sql: String) -> laravel::Result<()> {
    use laravel::db::sqlx::{AssertSqlSafe, Connection as _, Executor as _};

    let base_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1/laravel".into());
    let (prefix, _) = base_url
        .rsplit_once('/')
        .ok_or_else(|| laravel::Error::msg("DATABASE_URL does not name a database"))?;
    let admin_url = format!("{prefix}/postgres");
    let mut connection = db::sqlx::postgres::PgConnection::connect(&admin_url).await?;
    connection.execute(db::sqlx::raw_sql(AssertSqlSafe(sql))).await?;
    Ok(())
}

pub fn database_url(database: &str) -> laravel::Result<String> {
    let base_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1/laravel".into());
    let (prefix, _) = base_url
        .rsplit_once('/')
        .ok_or_else(|| laravel::Error::msg("DATABASE_URL does not name a database"))?;
    Ok(format!("{prefix}/{database}"))
}

pub async fn migrated_app(database_prefix: &str) -> laravel::Result<(Application, String)> {
    let database = format!("{database_prefix}_{}", str::uuid().simple());
    admin_execute(format!("CREATE DATABASE {database}")).await?;
    let url = database_url(&database)?;
    let external_app = app::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([("DATABASE_URL", url.clone()), ("ADMIN_DATABASE_URL", url)])
        .create();
    external_app.command("migrate").await.assert_successful();
    Ok((external_app, database))
}

pub async fn drop_database(database: String) -> laravel::Result<()> {
    admin_execute(format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)")).await
}
