use invoice_api_rust::invoice::{Invoice, LineItem, TaxRate, calculate_totals};
use invoice_api_rust::store::{
    InvoiceRow, ListFilter, StoreError, create_invoice, find_by_totals, get_invoice, list_invoices,
};
use sqlx::PgPool;

fn item(quantity: i32) -> LineItem {
    LineItem {
        tax_rate: TaxRate::Standard,
        description: String::from("pens"),
        quantity,
        unit_price: 150,
    }
}

fn invoice(items: Vec<LineItem>) -> Invoice {
    Invoice {
        vendor: String::from("Acme"),
        issue_date: String::from("2026-11-01"),
        due_date: String::from("2026-11-30"),
        items,
    }
}

fn invoice_on(vendor: &str, due_date: &str) -> Invoice {
    Invoice {
        vendor: String::from(vendor),
        issue_date: String::from("2026-11-01"),
        due_date: String::from(due_date),
        items: vec![item(1)],
    }
}

/// Six invoices: three share a due date (so the id has to break ties), two vendors.
/// Returns (due_date, vendor, id), already in the order the API must give.
async fn seed(pool: &PgPool) -> Vec<(String, String, String)> {
    let data = [
        ("Acme", "2026-11-30"),
        ("Zed", "2026-11-30"),
        ("Acme", "2026-11-30"),
        ("Acme", "2026-12-01"),
        ("Zed", "2026-12-01"),
        ("Acme", "2026-12-02"),
    ];
    let mut rows = Vec::new();
    for (vendor, due_date) in data {
        let invoice = invoice_on(vendor, due_date);
        let totals = calculate_totals(&invoice.items);
        let id = create_invoice(pool, &invoice, &totals).await.unwrap();
        rows.push((due_date.to_string(), vendor.to_string(), id));
    }
    rows.sort_by(|a, b| (&a.0, &a.2).cmp(&(&b.0, &b.2))); // the API's order: due date, then id
    rows
}

fn ids(rows: Vec<InvoiceRow>) -> Vec<String> {
    rows.into_iter().map(|row| row.id).collect()
}

#[sqlx::test]
async fn saves_an_invoice_and_its_items(pool: PgPool) {
    let invoice = invoice(vec![item(2), item(1)]);
    let totals = calculate_totals(&invoice.items);

    let id = create_invoice(&pool, &invoice, &totals).await.unwrap();

    let items: i64 =
        sqlx::query_scalar("SELECT count(*) FROM invoice_items WHERE invoice_id = $1::uuid")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let total: i64 = sqlx::query_scalar("SELECT total FROM invoices WHERE id = $1::uuid")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(id.len(), 36);
    assert_eq!(items, 2);
    assert_eq!(total, totals.total);
}

#[sqlx::test]
async fn a_failing_item_rolls_everything_back(pool: PgPool) {
    let invoice = invoice(vec![item(1), item(0)]);
    let totals = calculate_totals(&invoice.items);

    let result = create_invoice(&pool, &invoice, &totals).await;

    assert!(result.is_err());
    let saved: i64 = sqlx::query_scalar("SELECT count(*) FROM invoices")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved, 0);
}

#[sqlx::test]
async fn loads_what_was_saved_in_order(pool: PgPool) {
    let invoice = invoice(vec![item(2), item(1)]);
    let totals = calculate_totals(&invoice.items);
    let id = create_invoice(&pool, &invoice, &totals).await.unwrap();

    let loaded = get_invoice(&pool, &id).await.unwrap();

    assert_eq!(loaded.id, id);
    assert_eq!(loaded.invoice, invoice);
    assert_eq!(loaded.totals, totals);
}

#[sqlx::test]
async fn an_unknown_id_is_not_found(pool: PgPool) {
    let result = get_invoice(&pool, "7b0d1f5e-3c1a-4a52-9a43-0c2f6a5d8e11").await;

    assert!(matches!(result, Err(StoreError::NotFound)));
}

#[sqlx::test]
async fn an_id_that_is_not_a_uuid_is_not_found(pool: PgPool) {
    let result = get_invoice(&pool, "inv_999").await;

    assert!(matches!(result, Err(StoreError::NotFound)));
}

#[sqlx::test]
async fn every_combination_of_filters_matches_a_plain_rust_filter(pool: PgPool) {
    let all = seed(&pool).await;
    let cursor = (all[1].0.clone(), all[1].2.clone());

    for with_vendor in [false, true] {
        for with_before in [false, true] {
            for with_cursor in [false, true] {
                let filter = ListFilter {
                    vendor: with_vendor.then(|| String::from("Acme")),
                    due_before: with_before.then(|| String::from("2026-12-02")),
                    after: with_cursor.then(|| cursor.clone()),
                    limit: 100,
                };

                let got = ids(list_invoices(&pool, &filter).await.unwrap());

                let want: Vec<String> = all
                    .iter()
                    .filter(|(due, vendor, id)| {
                        (!with_vendor || vendor == "Acme")
                            && (!with_before || due.as_str() < "2026-12-02")
                            && (!with_cursor || (due, id) > (&cursor.0, &cursor.1))
                    })
                    .map(|(_, _, id)| id.clone())
                    .collect();
                assert_eq!(
                    got, want,
                    "vendor={with_vendor} before={with_before} cursor={with_cursor}"
                );
            }
        }
    }
}

#[sqlx::test]
async fn following_the_cursor_visits_every_invoice_once(pool: PgPool) {
    let all = seed(&pool).await;
    let mut seen = Vec::new();
    let mut after = None;

    for _ in 0..10 {
        let filter = ListFilter {
            after: after.clone(),
            limit: 2,
            ..Default::default()
        };
        let page = list_invoices(&pool, &filter).await.unwrap();
        if page.is_empty() {
            break;
        }
        let last = page.last().unwrap();
        after = Some((last.due_date.clone(), last.id.clone()));
        seen.extend(ids(page));
    }

    let want: Vec<String> = all.into_iter().map(|(_, _, id)| id).collect();
    assert_eq!(seen, want);
}

#[sqlx::test]
async fn a_cursor_id_that_is_not_a_uuid_is_a_bad_cursor(pool: PgPool) {
    let filter = ListFilter {
        after: Some((String::from("2026-11-30"), String::from("inv_1"))),
        limit: 5,
        ..Default::default()
    };

    let result = list_invoices(&pool, &filter).await;

    assert!(matches!(result, Err(StoreError::BadCursor)));
}

#[sqlx::test]
async fn finds_only_the_invoices_with_one_of_the_totals(pool: PgPool) {
    // quantity 1, 2 and 3 of a 150 pen at 10% tax give three different totals
    let mut saved = Vec::new();
    for (quantity, due_date) in [(1, "2026-12-03"), (2, "2026-12-01"), (3, "2026-12-02")] {
        let mut invoice = invoice_on("Acme", due_date);
        invoice.items = vec![item(quantity)];
        let totals = calculate_totals(&invoice.items);
        let id = create_invoice(&pool, &invoice, &totals).await.unwrap();
        saved.push((id, totals.total));
    }

    // totals of the 1st and 3rd invoice, one that matches nothing, and a repeated one
    let wanted = [saved[2].1, saved[0].1, 1, saved[0].1];
    let found = find_by_totals(&pool, &wanted).await.unwrap();

    let got: Vec<(&str, i64)> = found.iter().map(|s| (s.id.as_str(), s.total)).collect();
    // the 3rd invoice is due first (12-02), the 1st later (12-03): due date order, not insertion order
    assert_eq!(
        got,
        [
            (saved[2].0.as_str(), saved[2].1),
            (saved[0].0.as_str(), saved[0].1)
        ]
    );
    assert!(found.iter().all(|s| s.vendor == "Acme"));
}

#[sqlx::test]
async fn no_totals_finds_nothing(pool: PgPool) {
    seed(&pool).await;

    let found = find_by_totals(&pool, &[]).await.unwrap();

    assert!(found.is_empty());
}
