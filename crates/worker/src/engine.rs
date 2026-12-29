//! DuckDB with everything switched off that leads out of the job.

use std::path::Path;

use duckdb::Connection;

/// Opens a database in memory that can read the `inputs` and use the `work` folder, and nothing
/// else. It cannot install or load anything, and the settings cannot be changed afterwards.
pub fn open(work: &Path, memory_bytes: u64, inputs: &[&Path]) -> duckdb::Result<Connection> {
    let connection = Connection::open_in_memory()?;
    let files: Vec<String> = inputs.iter().map(|path| path_literal(path)).collect();
    let settings = format!(
        "SET threads = 2;
         SET memory_limit = '{mebibytes}MiB';
         SET temp_directory = {temp};
         SET max_temp_directory_size = '4GiB';
         SET autoinstall_known_extensions = false;
         SET autoload_known_extensions = false;
         SET allow_community_extensions = false;
         SET allow_persistent_secrets = false;
         SET allowed_paths = [{files}];
         SET allowed_directories = [{work}];
         SET enable_external_access = false;
         SET TimeZone = 'UTC';
         SET errors_as_json = true;
         SET lock_configuration = true;",
        mebibytes = memory_bytes / (1024 * 1024),
        temp = path_literal(&work.join("tmp")),
        files = files.join(", "),
        work = path_literal(work),
    );
    connection.execute_batch(&settings)?;
    Ok(connection)
}

/// A text in SQL.
pub fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

pub fn path_literal(path: &Path) -> String {
    literal(&path.to_string_lossy())
}

/// A name of a table or a column in SQL.
pub fn identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(connection: &Connection, sql: &str) -> duckdb::Result<()> {
        connection.prepare(sql)?.query([])?.next().map(|_| ())
    }

    /// Without the locks of the operating system, so that this shows what DuckDB refuses itself.
    #[test]
    fn duckdb_refuses_all_that_leads_out_of_the_job() {
        let root = std::env::temp_dir().join(format!("d2d-engine-{}", uuid::Uuid::now_v7()));
        let work = root.join("work");
        std::fs::create_dir_all(work.join("tmp")).unwrap();
        let input = root.join("input.csv");
        let other = root.join("other.csv");
        std::fs::write(&input, "a\n1\n").unwrap();
        std::fs::write(&other, "a\n2\n").unwrap();

        let connection = open(&work, 256 * 1024 * 1024, &[&input]).unwrap();
        let allowed = format!("SELECT * FROM read_csv({})", path_literal(&input));
        run(&connection, &allowed).unwrap();

        let other = path_literal(&other);
        let outside = path_literal(&root.join("out.csv"));
        let refused = [
            format!("SELECT * FROM read_csv({other})"),
            format!("SELECT * FROM read_text({other})"),
            format!("COPY (SELECT 1) TO {outside}"),
            format!("ATTACH {outside} AS other"),
            "SELECT * FROM read_csv('http://192.0.2.1/data.csv')".to_owned(),
            "INSTALL httpfs".to_owned(),
            "LOAD httpfs".to_owned(),
            "SET enable_external_access = true".to_owned(),
            "SET lock_configuration = false".to_owned(),
            "SET allowed_directories = ['/']".to_owned(),
        ];
        for sql in &refused {
            assert!(run(&connection, sql).is_err(), "DuckDB ran: {sql}");
        }
        assert!(!root.join("out.csv").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
