//! The marker of a page and the condition for the rows after it.

use data2dash_protocol::keyset::{
    Condition, KeyValue, MAX_MARKER_BYTES, NullOrder, OrderTerm, decode_marker, encode_marker,
};

fn term(column: &str, descending: bool, nullable: bool) -> OrderTerm {
    OrderTerm {
        column: column.to_owned(),
        descending,
        nullable,
    }
}

/// The condition with `$1`, `$2`, … and the value of the term of each placeholder.
fn condition(
    order: &[OrderTerm],
    values: &[KeyValue],
    nulls: NullOrder,
    row_values: bool,
) -> (String, Vec<usize>) {
    let columns: Vec<String> = order.iter().map(|t| t.column.clone()).collect();
    let mut bound = Vec::new();
    let sql = Condition {
        columns: &columns,
        order,
        values,
        nulls,
        row_values,
    }
    .sql(|index| {
        bound.push(index);
        format!("${}", bound.len())
    });
    (sql, bound)
}

#[test]
fn a_marker_holds_only_for_the_order_it_was_made_for() {
    let order = [term("a", false, false), term("b", true, true)];
    let values = vec![
        KeyValue::Text("'; DROP TABLE t; --".to_owned()),
        KeyValue::Null,
    ];
    let token = encode_marker(&order, values.clone());

    assert!(decode_marker(&token, &order) == Some(values));
    for other in [
        vec![term("a", false, false)],
        vec![term("b", true, true), term("a", false, false)],
        vec![term("a", true, false), term("b", true, true)],
        vec![term("a", false, false), term("c", true, true)],
    ] {
        assert!(decode_marker(&token, &other).is_none());
    }
    for forged in [
        "",
        "not json",
        "{\"order\":[[\"a\",false],[\"b\",true]],\"values\":[\"null\"]}",
        &format!("{token}{}", " ".repeat(MAX_MARKER_BYTES)),
    ] {
        assert!(decode_marker(forged, &order).is_none(), "{forged:.80}");
    }
}

#[test]
fn a_key_of_several_columns_is_compared_as_a_row() {
    let order = [term("a", false, false), term("b", false, false)];
    let values = [KeyValue::Int(1), KeyValue::Int(2)];

    let (sql, bound) = condition(&order, &values, NullOrder::Last, true);

    assert_eq!(sql, "(a, b) > ($1, $2)");
    assert_eq!(bound, [0, 1]);
}

#[test]
fn mixed_directions_and_nulls_are_written_out() {
    let order = [term("a", true, false), term("b", false, false)];
    let values = [KeyValue::Int(1), KeyValue::Int(2)];
    let (sql, bound) = condition(&order, &values, NullOrder::Last, true);
    assert_eq!(sql, "a <= $1 AND ((a < $2) OR (a = $3 AND b > $4))");
    assert_eq!(bound, [0, 0, 0, 1]);

    // NULL comes last in an ascending order here: after a value, the NULLs follow.
    let order = [term("n", false, true), term("id", false, false)];
    let (sql, _) = condition(&order, &values, NullOrder::Last, true);
    assert_eq!(sql, "(((n > $1 OR n IS NULL)) OR (n = $2 AND id > $3))");
    let at_null = [KeyValue::Null, KeyValue::Int(2)];
    let (sql, _) = condition(&order, &at_null, NullOrder::Last, true);
    assert_eq!(sql, "((n IS NULL AND id > $1))");

    // And first here: after a NULL, the values follow.
    let (sql, _) = condition(&order, &at_null, NullOrder::First, true);
    assert_eq!(sql, "((n IS NOT NULL) OR (n IS NULL AND id > $1))");
}

#[test]
fn text_that_is_not_utf8_keeps_its_bytes() {
    let value = KeyValue::raw_text(b"a\xff");
    let KeyValue::RawText(encoded) = value else {
        panic!("not raw text");
    };
    assert_eq!(KeyValue::decode_bytes(&encoded), Some(b"a\xff".to_vec()));
    assert!(KeyValue::raw_text(b"a") == KeyValue::Text("a".to_owned()));
}
