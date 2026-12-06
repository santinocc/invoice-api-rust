use invoice_api_rust::grpc::InvoiceGrpc;
use invoice_api_rust::grpc::proto::GetInvoiceRequest;
use invoice_api_rust::grpc::proto::invoice_service_server::InvoiceService;
use invoice_api_rust::invoice::{Invoice, LineItem, TaxRate, calculate_totals};
use invoice_api_rust::store::create_invoice;
use sqlx::PgPool;
use tonic::{Code, Request};

fn ask(id: &str) -> Request<GetInvoiceRequest> {
    Request::new(GetInvoiceRequest {
        id: String::from(id),
    })
}

#[sqlx::test]
async fn a_saved_invoice_comes_back_with_its_items_in_order(pool: PgPool) {
    let invoice = Invoice {
        vendor: String::from("Acme"),
        issue_date: String::from("2026-11-01"),
        due_date: String::from("2026-11-30"),
        items: vec![
            LineItem {
                tax_rate: TaxRate::Reduced,
                description: String::from("rice"),
                quantity: 2,
                unit_price: 540,
            },
            LineItem {
                tax_rate: TaxRate::Standard,
                description: String::from("paper"),
                quantity: 1,
                unit_price: 1000,
            },
        ],
    };
    let totals = calculate_totals(&invoice.items);
    let id = create_invoice(&pool, &invoice, &totals).await.unwrap();

    let answer = InvoiceGrpc::new(pool)
        .get_invoice(ask(&id))
        .await
        .unwrap()
        .into_inner();

    assert_eq!(answer.id, id);
    assert_eq!(answer.vendor, "Acme");
    assert_eq!(answer.due_date, "2026-11-30");
    assert_eq!(
        (answer.subtotal, answer.tax, answer.total),
        (totals.subtotal, totals.tax, totals.total)
    );
    let items: Vec<(&str, i32, i64, i64)> = answer
        .items
        .iter()
        .map(|i| (i.description.as_str(), i.quantity, i.unit_price, i.tax_rate))
        .collect();
    assert_eq!(items, vec![("rice", 2, 540, 8), ("paper", 1, 1000, 10)]);
}

#[sqlx::test]
async fn an_id_nobody_has_is_not_found(pool: PgPool) {
    let status = InvoiceGrpc::new(pool)
        .get_invoice(ask("00000000-0000-0000-0000-000000000000"))
        .await
        .unwrap_err();

    assert_eq!(status.code(), Code::NotFound);
    assert_eq!(status.message(), "invoice not found");
}

#[sqlx::test]
async fn a_malformed_or_empty_id_is_not_found_too(pool: PgPool) {
    let service = InvoiceGrpc::new(pool);

    for id in ["inv_999", ""] {
        let status = service.get_invoice(ask(id)).await.unwrap_err();
        assert_eq!(status.code(), Code::NotFound, "id {id:?}");
    }
}

#[sqlx::test]
async fn a_database_failure_is_internal_and_says_nothing_about_it(pool: PgPool) {
    let service = InvoiceGrpc::new(pool.clone());
    pool.close().await;

    let status = service
        .get_invoice(ask("00000000-0000-0000-0000-000000000000"))
        .await
        .unwrap_err();

    assert_eq!(status.code(), Code::Internal);
    assert_eq!(status.message(), "could not load the invoice");
}
