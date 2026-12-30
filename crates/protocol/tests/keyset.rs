//! The marker of a page and the condition for the rows after it.

use data2dash_protocol::keyset::{
    Condition, KeyValue, MAX_MARKER_BYTES, NullOrder, OrderTerm, Seek, decode_marker, encode_marker,
};

fn term(column: &str, descending: bool, nullable: bool) -> OrderTerm {
    OrderTerm {
        column: column.to_owned(),
        descending,
        nullable,
    }
}

/// The ranges with `$1`, `$2`, … in each, and the term of each placeholder.
fn ranges(
    order: &[OrderTerm],
    values: &[KeyValue],
    nulls: NullOrder,
    seek: Seek,
) -> Vec<(String, Vec<usize>)> {
    let columns: Vec<String> = order.iter().map(|t| t.column.clone()).collect();
    Condition {
        columns: &columns,
        order,
        values,
        nulls,
        seek,
    }
    .ranges(|_, place| format!("${}", place + 1))
    .into_iter()
    .map(|range| (range.condition, range.terms))
    .collect()
}

/// The condition of an order that has one range.
fn condition(
    order: &[OrderTerm],
    values: &[KeyValue],
    nulls: NullOrder,
    seek: Seek,
) -> (String, Vec<usize>) {
    let mut found = ranges(order, values, nulls, seek);
    assert_eq!(found.len(), 1);
    found.remove(0)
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
fn a_marker_holds_null_only_for_a_column_that_may_be_null() {
    let order = [term("n", false, true), term("id", false, false)];
    let marker = |values| encode_marker(&order, values);

    let at_null = marker(vec![KeyValue::Null, KeyValue::Int(1)]);
    assert!(decode_marker(&at_null, &order).is_some());
    let null_key = marker(vec![KeyValue::Int(1), KeyValue::Null]);
    assert!(decode_marker(&null_key, &order).is_none());
}

#[test]
fn a_key_of_several_columns_is_compared_as_a_row() {
    let order = [term("a", false, false), term("b", false, false)];
    let values = [KeyValue::Int(1), KeyValue::Int(2)];

    let (sql, bound) = condition(&order, &values, NullOrder::Last, Seek::RowValues);

    assert_eq!(sql, "(a, b) > ($1, $2)");
    assert_eq!(bound, [0, 1]);
}

#[test]
fn without_row_values_each_range_is_one_piece_of_an_index() {
    let order = [term("a", true, false), term("b", true, false)];
    let values = [KeyValue::Int(1), KeyValue::Int(2)];

    let found = ranges(&order, &values, NullOrder::First, Seek::Ranges);

    // First the rows with the same `a`, then the rows after it.
    assert_eq!(
        found,
        [
            ("a = $1 AND b < $2".to_owned(), vec![0, 1]),
            ("a < $1".to_owned(), vec![0]),
        ]
    );

    let (sql, _) = condition(&order, &values, NullOrder::First, Seek::Either);
    assert_eq!(sql, "a <= $1 AND ((a < $2) OR (a = $3 AND b < $4))");
}

#[test]
fn the_rows_without_a_value_are_ranges_of_their_own() {
    let order = [term("n", false, true), term("id", false, false)];
    let at_value = [KeyValue::Int(1), KeyValue::Int(2)];
    let at_null = [KeyValue::Null, KeyValue::Int(2)];
    let after = |values: &[KeyValue], nulls| -> Vec<String> {
        ranges(&order, values, nulls, Seek::RowValues)
            .into_iter()
            .map(|(condition, _)| condition)
            .collect()
    };

    // NULL comes last in an ascending order here: after the values, the NULLs follow.
    assert_eq!(
        after(&at_value, NullOrder::Last),
        ["(n, id) > ($1, $2)", "n IS NULL"]
    );
    assert_eq!(after(&at_null, NullOrder::Last), ["n IS NULL AND id > $1"]);

    // And first here: after a NULL, the values follow.
    assert_eq!(after(&at_value, NullOrder::First), ["(n, id) > ($1, $2)"]);
    assert_eq!(
        after(&at_null, NullOrder::First),
        ["n IS NULL AND id > $1", "n IS NOT NULL"]
    );

    // All rows of a range without a value need no order by the column.
    let order_from: Vec<usize> = Condition {
        columns: &["n".to_owned(), "id".to_owned()],
        order: &order,
        values: &at_value,
        nulls: NullOrder::Last,
        seek: Seek::Either,
    }
    .ranges(|_, _| "?".to_owned())
    .iter()
    .map(|range| range.order_from)
    .collect();
    assert_eq!(order_from, [0, 1]);

    // The placeholder of a key belongs to its term.
    let found = ranges(&order, &at_null, NullOrder::First, Seek::Ranges);
    assert_eq!(found[0].1, [1]);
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
