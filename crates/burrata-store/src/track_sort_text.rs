//! SQLite adapter for the shared track-sort text contract.
use burrata_core::release_date::ReleaseWindow;
pub use burrata_core::track_sort_text::*;
use rusqlite::{functions::FunctionFlags, Connection};

/// Install the Unicode sort collation and lowercase function on every SQL connection that uses
/// track-sort expressions. Locale/data initialization failure prevents the connection from opening.
pub fn register_sqlite(connection: &Connection) -> std::result::Result<(), String> {
    let text_collator = collator()?;
    connection
        .create_collation("TRACK_TEXT", move |left, right| {
            text_collator.compare(left, right)
        })
        .map_err(|error| error.to_string())?;
    connection
        .create_scalar_function(
            "strict_sort_count",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |context| {
                let value: rusqlite::types::Value = context.get(0)?;
                let json = match value {
                    rusqlite::types::Value::Integer(number) => serde_json::json!(number),
                    rusqlite::types::Value::Real(number) => serde_json::Number::from_f64(number)
                        .map(serde_json::Value::Number)
                        .unwrap_or(serde_json::Value::Null),
                    rusqlite::types::Value::Text(value) => serde_json::Value::String(value),
                    _ => serde_json::Value::Null,
                };
                Ok(parse_sort_count(&json))
            },
        )
        .map_err(|error| error.to_string())?;
    connection
        .create_scalar_function(
            "strict_sort_date",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |context| {
                let value: rusqlite::types::Value = context.get(0)?;
                let parsed = match value {
                    rusqlite::types::Value::Text(value) => parse_sort_date(&value),
                    _ => None,
                };
                Ok(parsed)
            },
        )
        .map_err(|error| error.to_string())?;
    connection
        .create_scalar_function(
            "unicode_lower",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |context| {
                let value: Option<String> = context.get(0)?;
                Ok(value.map(|value| lowercase(&value)))
            },
        )
        .map_err(|error| error.to_string())?;
    connection
        .create_scalar_function(
            "search_fold",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |context| {
                let value: Option<String> = context.get(0)?;
                Ok(value.map(|value| burrata_core::text_fold::search_fold(&value)))
            },
        )
        .map_err(|error| error.to_string())?;
    connection
        .create_scalar_function(
            "release_overlaps",
            3,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| {
                let window = ReleaseWindow {
                    first: ctx.get(1)?,
                    last: ctx.get(2)?,
                };
                Ok(window.matches(ctx.get_raw(0).as_str().ok()))
            },
        )
        .map_err(|error| error.to_string())?;
    // Libraries saved before provider dates were normalized still hold written
    // dates, so library year filtering and sorting read them through this.
    connection
        .create_scalar_function(
            "release_date_iso",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |context| {
                let value: Option<String> = context.get(0)?;
                Ok(value
                    .and_then(|value| burrata_core::release_date::normalize_release_date(&value))
                    .unwrap_or_default())
            },
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn release_window_conforms_in_memory_and_in_sql() {
        let connection = Connection::open_in_memory().unwrap();
        register_sqlite(&connection).unwrap();
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../../tests/fixtures/release-window.json"))
                .unwrap();
        for case in cases {
            let window =
                ReleaseWindow::parse(case["releaseFrom"].as_str(), case["releaseTo"].as_str())
                    .unwrap()
                    .unwrap();
            let date = case["date"].as_str();
            let expected = case["matches"].as_bool().unwrap();
            assert_eq!(window.matches(date), expected, "{case}");
            let matched: bool = connection
                .query_row(
                    "SELECT release_overlaps(?1,?2,?3)",
                    rusqlite::params![date, window.first, window.last],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(matched, expected, "{case}");
        }
    }

    fn fixtures() -> Value {
        serde_json::from_str(include_str!(
            "../../../tests/fixtures/track-sort-conformance.json"
        ))
        .unwrap()
    }

    #[test]
    fn shared_text_fixtures_match_sql_unicode_lowercase_and_collation() {
        let connection = Connection::open_in_memory().unwrap();
        register_sqlite(&connection).unwrap();
        let fixtures = fixtures();
        assert_eq!(fixtures["locale"].as_str().unwrap(), SORT_LOCALE);
        for case in fixtures["queryCases"].as_array().unwrap() {
            let actual: bool = connection
                .query_row(
                    "SELECT instr(unicode_lower(?1), unicode_lower(?2)) > 0",
                    rusqlite::params![
                        case["text"].as_str().unwrap(),
                        case["query"].as_str().unwrap()
                    ],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(actual, case["matches"].as_bool().unwrap());
        }
        for case in fixtures["sortCases"].as_array().unwrap() {
            let input = case["input"].as_array().unwrap();
            connection.execute_batch("DROP TABLE IF EXISTS fixture_sort; CREATE TEMP TABLE fixture_sort(value TEXT, occurrence INTEGER);").unwrap();
            for (index, value) in input.iter().enumerate() {
                connection
                    .execute(
                        "INSERT INTO fixture_sort(value, occurrence) VALUES(?1, ?2)",
                        rusqlite::params![value.as_str().unwrap(), index as i64],
                    )
                    .unwrap();
            }
            let actual = connection
                .prepare(
                    "SELECT value FROM fixture_sort ORDER BY value COLLATE TRACK_TEXT, occurrence",
                )
                .unwrap()
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            let expected = case["expected"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(
                actual.iter().map(String::as_str).collect::<Vec<_>>(),
                expected
            );
        }
        for pair in fixtures["equalPairs"].as_array().unwrap() {
            let ordering: bool = connection
                .query_row(
                    "SELECT ?1 COLLATE TRACK_TEXT = ?2",
                    rusqlite::params![pair[0].as_str().unwrap(), pair[1].as_str().unwrap()],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(ordering, "fixture pair should compare equal: {pair}");
        }
        let tied = fixtures["stableTies"].as_array().unwrap();
        connection.execute_batch("DROP TABLE IF EXISTS fixture_sort; CREATE TEMP TABLE fixture_sort(value TEXT, occurrence INTEGER);").unwrap();
        for (index, value) in tied.iter().enumerate() {
            connection
                .execute(
                    "INSERT INTO fixture_sort(value, occurrence) VALUES(?1, ?2)",
                    rusqlite::params![value.as_str().unwrap(), index as i64],
                )
                .unwrap();
        }
        let actual = connection
            .prepare("SELECT value FROM fixture_sort ORDER BY value COLLATE TRACK_TEXT, occurrence")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        let expected = tied
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            actual.iter().map(String::as_str).collect::<Vec<_>>(),
            expected,
            "primary-strength equality preserves occurrence order"
        );
    }
}
