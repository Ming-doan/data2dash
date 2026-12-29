use data2dash_protocol::{
    catalog::{CatalogCheck, CatalogError, MAX_CATALOG_NAME_BYTES, MAX_CATALOG_TABLES},
    sources::{CanonicalType, DiscoveredColumn, DiscoveredForeignKey, DiscoveredTable, TableKind},
};

fn column(name: &str) -> DiscoveredColumn {
    DiscoveredColumn {
        name: name.to_owned(),
        ordinal_position: 1,
        data_type: "text".to_owned(),
        canonical_type: CanonicalType::Text,
        nullable: true,
        is_primary_key: false,
        primary_key_position: None,
        is_indexed: false,
        comment: None,
    }
}

fn foreign_key(name: &str) -> DiscoveredForeignKey {
    DiscoveredForeignKey {
        constraint_name: name.to_owned(),
        from_columns: vec!["a".to_owned()],
        to_database: String::new(),
        to_schema: String::new(),
        to_table: "other".to_owned(),
        to_columns: vec!["id".to_owned()],
    }
}

fn table(name: &str) -> DiscoveredTable {
    DiscoveredTable {
        database_name: String::new(),
        schema_name: String::new(),
        name: name.to_owned(),
        kind: TableKind::Table,
        row_estimate: None,
        comment: None,
        columns: vec![column("a"), column("b")],
        foreign_keys: vec![foreign_key("fk_1"), foreign_key("fk_2")],
    }
}

fn check(change: impl FnOnce(&mut DiscoveredTable)) -> Result<(), CatalogError> {
    let mut table = table("t");
    change(&mut table);
    CatalogCheck::default().add(&table)
}

#[test]
fn names_are_unique_and_can_be_stored() {
    let invalid = |result| matches!(result, Err(CatalogError::Invalid(_)));
    assert_eq!(check(|_| {}), Ok(()));
    assert!(invalid(check(|t| t.columns.push(column("a")))));
    assert!(invalid(check(|t| t.foreign_keys.push(foreign_key("fk_1")))));
    assert!(invalid(check(|t| t.foreign_keys.push(foreign_key("")))));
    assert!(invalid(check(|t| t.foreign_keys[0].to_columns.clear())));
    assert!(invalid(check(|t| t.name.clear())));
    assert!(invalid(check(|t| t.comment = Some("a\0b".to_owned()))));
    assert!(invalid(check(
        |t| t.columns[0].name = "x".repeat(MAX_CATALOG_NAME_BYTES + 1)
    )));

    let mut catalog = CatalogCheck::default();
    catalog.add(&table("t")).unwrap();
    assert!(invalid(catalog.add(&table("t"))));
    let other_schema = DiscoveredTable {
        schema_name: "other".to_owned(),
        ..table("t")
    };
    assert_eq!(catalog.add(&other_schema), Ok(()));
}

#[test]
fn the_number_of_tables_is_limited() {
    let mut catalog = CatalogCheck::default();
    for index in 0..MAX_CATALOG_TABLES {
        catalog.add(&table(&index.to_string())).unwrap();
    }
    assert_eq!(catalog.add(&table("one more")), Err(CatalogError::TooLarge));
}
