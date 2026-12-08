use aifina_testkit::TestPg19;
use std::sync::OnceLock;

pub(crate) struct TestConnections {
    pub(crate) superuser_dsn: String,
    pub(crate) runtime_dsn: String,
}

pub(crate) fn connections(database: &str, password: &str) -> Result<TestConnections, String> {
    if let (Ok(superuser_dsn), Ok(runtime_dsn)) = (
        std::env::var("AIFINA_PG19_TEST_SUPERUSER_DSN"),
        std::env::var("AIFINA_PG19_TEST_RUNTIME_DSN"),
    ) {
        return Ok(TestConnections {
            superuser_dsn,
            runtime_dsn,
        });
    }

    static SERVER: OnceLock<Result<TestPg19, String>> = OnceLock::new();
    let server = SERVER
        .get_or_init(|| TestPg19::start("org", database, "aifina_test_pw"))
        .as_ref()
        .map_err(Clone::clone)?;
    Ok(TestConnections {
        superuser_dsn: server.dsn(database, "postgres", "aifina_test_pw"),
        runtime_dsn: server.dsn(database, "aifina_runtime", password),
    })
}
