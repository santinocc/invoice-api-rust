use invoice_api_rust::invoice::{Invoice, LineItem, TaxRate, calculate_totals};
use invoice_api_rust::store::{StoreError, create_invoice, get_invoice};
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
