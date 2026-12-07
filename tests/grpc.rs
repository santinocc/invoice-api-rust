use std::time::Duration;

use invoice_api_rust::auth::{Role, Tokens};
use invoice_api_rust::grpc::proto::GetInvoiceRequest;
use invoice_api_rust::grpc::proto::invoice_service_client::InvoiceServiceClient;
use invoice_api_rust::grpc::proto::invoice_service_server::InvoiceService;
use invoice_api_rust::grpc::{InvoiceGrpc, serve};
use invoice_api_rust::invoice::{Invoice, LineItem, TaxRate, calculate_totals};
use invoice_api_rust::store::create_invoice;
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::timeout;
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

/// A gRPC server on a random free port, and the button that asks it to stop.
async fn start(
    pool: PgPool,
    tokens: Option<Tokens>,
) -> (
    std::net::SocketAddr,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve(
        listener,
        InvoiceGrpc::new(pool),
        tokens,
        async move {
            stopped.await.ok();
        },
    ));
    (address, stop, server)
}

/// Asks the server to stop and checks that it does, within a few seconds.
async fn stop_and_wait(
    stop: oneshot::Sender<()>,
    server: tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
) {
    stop.send(()).unwrap();
    timeout(Duration::from_secs(5), server)
        .await
        .expect("the server did not stop")
        .unwrap()
        .unwrap();
}

const SECRET: &str = "0123456789abcdef0123456789abcdef";
const NOBODY: &str = "00000000-0000-0000-0000-000000000000";

fn ask_with(id: &str, authorization: &str) -> Request<GetInvoiceRequest> {
    let mut request = ask(id);
    request
        .metadata_mut()
        .insert("authorization", authorization.parse().unwrap());
    request
}

#[sqlx::test]
async fn without_a_token_the_call_is_unauthenticated(pool: PgPool) {
    let tokens = Tokens::new(SECRET).unwrap();
    let (address, stop, server) = start(pool, Some(tokens)).await;

    let mut client = InvoiceServiceClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let status = client.get_invoice(ask(NOBODY)).await.unwrap_err();

    assert_eq!(status.code(), Code::Unauthenticated);
    assert_eq!(status.message(), "missing bearer token");
    stop_and_wait(stop, server).await;
}

#[sqlx::test]
async fn a_bad_token_is_unauthenticated(pool: PgPool) {
    let tokens = Tokens::new(SECRET).unwrap();
    let (address, stop, server) = start(pool, Some(tokens)).await;

    let mut client = InvoiceServiceClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let status = client
        .get_invoice(ask_with(NOBODY, "Bearer nonsense"))
        .await
        .unwrap_err();

    assert_eq!(status.code(), Code::Unauthenticated);
    assert_eq!(status.message(), "invalid token");
    stop_and_wait(stop, server).await;
}

#[sqlx::test]
async fn a_reader_gets_past_the_check(pool: PgPool) {
    let tokens = Tokens::new(SECRET).unwrap();
    let header = format!("Bearer {}", tokens.issue("ana", Role::Reader, 60));
    let (address, stop, server) = start(pool, Some(tokens)).await;

    let mut client = InvoiceServiceClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    // Past the check, the lookup runs and finds nothing: NOT_FOUND, not UNAUTHENTICATED.
    let status = client
        .get_invoice(ask_with(NOBODY, &header))
        .await
        .unwrap_err();

    assert_eq!(status.code(), Code::NotFound);
    stop_and_wait(stop, server).await;
}

#[sqlx::test]
async fn an_invoice_comes_back_over_a_real_port(pool: PgPool) {
    let invoice = Invoice {
        vendor: String::from("Acme"),
        issue_date: String::from("2026-11-01"),
        due_date: String::from("2026-11-30"),
        items: vec![LineItem {
            tax_rate: TaxRate::Standard,
            description: String::from("paper"),
            quantity: 3,
            unit_price: 1000,
        }],
    };
    let totals = calculate_totals(&invoice.items);
    let id = create_invoice(&pool, &invoice, &totals).await.unwrap();
    let (address, stop, server) = start(pool, None).await;

    let mut client = InvoiceServiceClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let answer = client.get_invoice(ask(&id)).await.unwrap().into_inner();

    assert_eq!(answer.id, id);
    assert_eq!(answer.vendor, "Acme");
    assert_eq!(answer.items.len(), 1);
    assert_eq!(answer.total, totals.total);
    stop_and_wait(stop, server).await;
}

#[sqlx::test]
async fn a_missing_invoice_is_not_found_over_the_wire_too(pool: PgPool) {
    let (address, stop, server) = start(pool, None).await;

    let mut client = InvoiceServiceClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let status = client
        .get_invoice(ask("00000000-0000-0000-0000-000000000000"))
        .await
        .unwrap_err();

    assert_eq!(status.code(), Code::NotFound);
    assert_eq!(status.message(), "invoice not found");
    stop_and_wait(stop, server).await;
}

#[sqlx::test]
async fn an_idle_server_stops_at_once(pool: PgPool) {
    let (_address, stop, server) = start(pool, None).await;

    stop.send(()).unwrap();

    let ended = timeout(Duration::from_secs(1), server)
        .await
        .expect("the server did not stop");
    ended.unwrap().unwrap();
}
