//! A live auction. Every action is defined once and serves HTTP, one
//! WebSocket, in-process calls, the test runner and the TypeScript types.
#![forbid(unsafe_code)]
use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationError, AuthenticationMethod, CredentialDefect, IssuerId, PrincipalContext,
        PrincipalId, SubjectId,
    },
    axum::{
        self,
        extract::Request,
        http::HeaderMap,
        middleware::{self, Next},
        response::Html,
        routing::get,
        Router,
    },
    core::{CancellationToken, OperationContext},
    live::{Feed, Live, LiveLimits},
    operations::{Call, LiveReply, Operation, OperationSocket, Operations, SignIn},
    prelude::*,
    realtime::ConnectionPolicy,
    secrets::{EnvironmentSecretProvider, SecretRef},
    AllowedHosts, AppError, RunningApi,
};
use apikit_cli::{
    HeaderSource, RealtimeExchange, RequestSpec, RunnerServices, TestFixture, TestSuite,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::watch};

/// The environment variable with the key of the example bidder.
pub const KEY: &str = "AUCTION_KEY";
/// Names of this server besides those of the machine it runs on.
pub const HOSTS: &str = "AUCTION_HOSTS";

/// Something for sale.
#[derive(Clone, Serialize, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
pub struct Lot {
    pub id: String,
    pub title: String,
    /// In cents.
    pub price: u64,
    /// Nobody yet when absent.
    pub leader: Option<String>,
}

#[derive(Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
#[serde(deny_unknown_fields)]
#[api_model(validate = Bid::check)]
pub struct Bid {
    pub lot: String,
    /// In cents.
    pub amount: u64,
}

impl Bid {
    fn check(&self) -> ApiResult<()> {
        if self.amount == 0 {
            return Err(ApiError::invalid("a bid must be positive"));
        }
        Ok(())
    }
}

#[derive(Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
#[serde(deny_unknown_fields)]
pub struct Above {
    pub lot: String,
    pub price: u64,
}

#[derive(Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub key: String,
}

struct Lots {
    all: watch::Sender<BTreeMap<String, Lot>>,
    /// Every changed lot. It is published under the lock of `all`, so a lot
    /// list and the position read with it belong together.
    changes: Feed<Lot>,
}

const LOTS: ResourceKey<Lots> = ResourceKey::new("lots");

fn lots(call: &Call) -> ApiResult<Arc<Lots>> {
    call.require(&LOTS)
}

fn unknown_lot() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "unknown_lot", "no such lot")
}

/// Tells the bidder who they are. The key was checked before this runs.
async fn open(call: Call, _: Key) -> ApiResult<String> {
    let bidder = call.principal().ok_or_else(ApiError::internal)?;
    Ok(bidder.subject().as_str().to_owned())
}

/// Returns how many connections ended. A caller on one of them learns it from
/// the reason of the close instead.
async fn revoke_key(call: Call, (): ()) -> ApiResult<usize> {
    let caller = call.principal().ok_or_else(ApiError::internal)?;
    let bidder = caller.identity().clone();
    // First the key, then the connections: one that is just being made is
    // refused by the authenticator or found here.
    call.require(&BIDDERS)?.revoke(bidder.clone());
    Ok(call.state().connections().end_where(
        "key_revoked",
        "This key is no longer accepted.",
        move |connection| {
            connection
                .principal()
                .is_some_and(|caller| *caller.identity() == bidder)
        },
    ))
}

async fn list(call: Call, (): ()) -> ApiResult<Vec<Lot>> {
    let lots = lots(&call)?;
    let all = lots.all.borrow().values().cloned().collect();
    Ok(all)
}

async fn bid(call: Call, bid: Bid) -> ApiResult<Lot> {
    let bidder = call
        .principal()
        .map(|principal| principal.subject().as_str().to_owned())
        .ok_or_else(ApiError::internal)?;
    let mut result = Err(unknown_lot());
    let lots = lots(&call)?;
    lots.all.send_if_modified(|all| {
        let Some(lot) = all.get_mut(&bid.lot) else {
            return false;
        };
        if bid.amount <= lot.price {
            result =
                Err(
                    ApiError::new(StatusCode::CONFLICT, "bid_too_low", "somebody offers more")
                        .with_data(json!({"price": lot.price})),
                );
            return false;
        }
        lot.price = bid.amount;
        lot.leader = Some(bidder);
        // The bid stands either way: followers who miss it are told to start
        // over from a new list.
        if let Err(error) = lots.changes.publish(lot) {
            eprintln!("auction: {error}");
        }
        result = Ok(lot.clone());
        true
    });
    result
}

/// Waits until the price is higher. A caller who loses interest cancels; the
/// function needs no code for that.
async fn outbid(call: Call, above: Above) -> ApiResult<Lot> {
    let mut lots = lots(&call)?.all.subscribe();
    let lots = lots
        .wait_for(|lots| {
            lots.get(&above.lot)
                .is_none_or(|lot| lot.price > above.price)
        })
        .await
        .map_err(ApiError::unexpected)?;
    lots.get(&above.lot).cloned().ok_or_else(unknown_lot)
}

/// Every lot now, and from then on each lot that changes.
async fn follow(call: Call, (): ()) -> ApiResult<LiveReply<Vec<Lot>, Lot>> {
    let lots = lots(&call)?;
    call.follow(&lots.changes)?
        .or_snapshot(|_| async {
            let all = lots.all.borrow();
            Ok((lots.changes.position(), all.values().cloned().collect()))
        })
        .await
}

pub fn operations() -> Operations {
    Operations::new()
        .add(
            Operation::new("lots.list", Access::Public)
                .summary("Every lot with its current price")
                .read_only()
                .http(HttpMethod::Get, "/lots", 200),
            list,
        )
        .add(
            Operation::new("lots.bid", Access::Authenticated)
                .summary("Offer more than the current price")
                // A client may raise its bid again before it knows the outcome.
                .in_order("bids")
                .timeout(Duration::from_secs(2))
                .http(HttpMethod::Post, "/lots/{lot}/bids", 200),
            bid,
        )
        .add(
            Operation::new("lots.outbid", Access::Public)
                .summary("Wait for a price above the given one")
                .read_only()
                .concurrency(100),
            outbid,
        )
        .add_live(
            Operation::new("lots.follow", Access::Public)
                .summary("Every lot, then each change of price")
                .read_only()
                .sse("/lots/events", ConnectionPolicy::default()),
            follow,
        )
        .add(
            Operation::new("session.open", Access::Authenticated)
                .summary("Say who is bidding, for clients that cannot send headers")
                .read_only(),
            open,
        )
        .add(
            Operation::new("key.revoke", Access::Authenticated)
                .summary("Give up a key that others may know; ends every connection made with it")
                .http(HttpMethod::Post, "/key/revocation", 200),
            revoke_key,
        )
}

struct LotsResource;

#[async_trait]
impl Resource for LotsResource {
    type Handle = Lots;

    async fn start(&self, _: &Registry) -> Result<Lots, ResourceError> {
        let clock = Lot {
            id: "clock".into(),
            title: "Wall clock".into(),
            price: 1000,
            leader: None,
        };
        let changes = Live::new(LiveLimits::default())
            .feed::<Lot>("lots.changes")
            // Must fit a message of every connection that follows.
            .max_event_bytes(4 * 1024)
            // Only the current price of a lot matters to whoever is behind.
            .latest_by(|lot| lot.id.clone())
            .open()
            .map_err(|_| ResourceError)?;
        Ok(Lots {
            all: watch::Sender::new(BTreeMap::from([(clock.id.clone(), clock)])),
            changes,
        })
    }

    async fn stop(&self, _: Arc<Lots>) -> Result<(), ResourceError> {
        Ok(())
    }

    async fn health(&self, lots: Arc<Lots>) -> Result<Option<()>, ResourceError> {
        Ok((!lots.all.borrow().is_empty()).then_some(()))
    }
}

/// The bidders by their keys, except for the keys that were given up.
struct Bidders {
    keys: ApiKeyAuthenticator,
    revoked: Mutex<HashSet<PrincipalId>>,
}

const BIDDERS: ResourceKey<Bidders> = ResourceKey::new("bidders");

impl Bidders {
    fn revoke(&self, bidder: PrincipalId) {
        let mut revoked = self.revoked.lock().unwrap_or_else(|e| e.into_inner());
        revoked.insert(bidder);
    }
}

#[async_trait]
impl Authenticator for Bidders {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        let bidder = self.keys.authenticate(headers, context).await?;
        let revoked = self.revoked.lock().unwrap_or_else(|e| e.into_inner());
        if revoked.contains(bidder.identity()) {
            return Err(AuthenticationError::InvalidCredentials);
        }
        drop(revoked);
        Ok(bidder)
    }

    fn security_scheme(&self) -> SecurityScheme {
        self.keys.security_scheme()
    }

    fn check(&self) -> Result<(), AppError> {
        self.keys.check()
    }

    async fn check_credentials(&self, context: &OperationContext) -> Result<(), CredentialDefect> {
        self.keys.check_credentials(context).await
    }
}

struct BiddersResource;

#[async_trait]
impl Resource for BiddersResource {
    type Handle = Bidders;

    async fn start(&self, _: &Registry) -> Result<Bidders, ResourceError> {
        Ok(Bidders {
            keys: keys(),
            revoked: Mutex::default(),
        })
    }

    async fn stop(&self, _: Arc<Bidders>) -> Result<(), ResourceError> {
        Ok(())
    }

    async fn health(&self, _: Arc<Bidders>) -> Result<Option<()>, ResourceError> {
        Ok(Some(()))
    }
}

fn keys() -> ApiKeyAuthenticator {
    let bidder = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("auction").expect("static issuer"),
            SubjectId::new("example-bidder").expect("static subject"),
        ),
        None,
        [],
        [],
        AuthenticationMethod::ApiKey,
        None,
    )
    .expect("static principal");
    ApiKeyAuthenticator::new(
        "x-api-key",
        Arc::new(EnvironmentSecretProvider),
        vec![ApiKeyCredential::new(
            SecretRef::parse(&format!("env:{KEY}")).expect("static secret reference"),
            bidder,
        )],
    )
    .expect("static key configuration")
}

pub fn application() -> Api {
    serve(operations())
}

/// The names this server answers for. Others are pages of somebody who pointed
/// their domain at it.
fn hosts() -> AllowedHosts {
    let own = std::env::var(HOSTS).unwrap_or_default();
    let own = own.split(',').map(str::trim).filter(|it| !it.is_empty());
    AllowedHosts::new(own.chain(["localhost", "127.0.0.1", "::1"])).expect("names of hosts")
}

/// The page of the auction house, which it had before it had an API.
fn pages(hosts: AllowedHosts) -> Router {
    let hosts = Arc::new(hosts);
    let known = middleware::from_fn(move |request: Request, next: Next| {
        let hosts = hosts.clone();
        async move {
            hosts.check(&request)?;
            Ok::<_, ApiError>(next.run(request).await)
        }
    });
    let home = || async { Html("<h1>Auction</h1><p><a href=\"/lots\">Lots</a>") };
    Router::new().route("/", get(home)).layer(known)
}

/// Serve the pages and the application with one server of this program.
pub async fn run(
    running: RunningApi,
    listener: TcpListener,
    stop: CancellationToken,
) -> Result<(), AppError> {
    let server = axum::serve(
        running.listener(listener),
        running.make_service(pages(hosts()).merge(running.router())),
    )
    .with_graceful_shutdown(stop.clone().cancelled_owned());
    let serving = async {
        let served = server.await;
        stop.cancel();
        served
    };
    // It ends the open connections, for which the server waits.
    let ending = async {
        stop.cancelled().await;
        running.shutdown().await
    };
    let (served, ended) = tokio::join!(serving, ending);
    served?;
    ended
}

/// The server around any set of operations.
pub fn serve(operations: Operations) -> Api {
    Api::new("Auction")
        .version("1.0.0")
        .allowed_hosts(hosts())
        // The lots live in memory and start afresh, so tests may write.
        .isolated_test_environment(true)
        .resource(LOTS.spec(LotsResource))
        .resource(BIDDERS.spec(BiddersResource))
        .authenticator_resource(&BIDDERS, keys().security_scheme())
        .operations(operations)
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/live", Access::Authenticated, 101),
            OperationSocket::new(policy()),
        )
        // The same for browsers, which send no headers with a WebSocket.
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/browser", Access::Public, 101),
            OperationSocket::new(policy())
                .sign_in(SignIn::new("session.open", |input: Key| input.key)),
        )
}

fn policy() -> ConnectionPolicy {
    ConnectionPolicy {
        max_message_bytes: 16 * 1024,
        ..ConnectionPolicy::default()
    }
}

/// The key of the example bidder, read from the environment when a case runs.
pub fn signed(mut request: RequestSpec) -> RequestSpec {
    request
        .headers
        .insert("x-api-key".into(), HeaderSource::Env { env: KEY.into() });
    request
}

const STRANGER: &str = "browser.stranger";

/// The messages of the cases that look at a connection itself.
pub fn services() -> RunnerServices {
    let exchange = RealtimeExchange::WebSocket {
        send: vec![json!({"id": 1, "op": "lots.list"})],
        receive: vec![json!({"id": 1, "error": {
            "status": 401,
            "code": "authentication_required",
            "detail": "The first message must be the call that signs in.",
        }})],
    };
    RunnerServices::default()
        .with_realtime_exchange(STRANGER, exchange)
        .expect("static exchange")
}

pub fn suite() -> TestSuite {
    TestSuite::new()
        .case(
            TestFixture::new("lots.list", RequestSpec::new("GET", "/lots"), 200)
                .assert_json("/0/id", json!("clock")),
        )
        .case(
            TestFixture::new(
                "bid.http",
                signed(
                    RequestSpec::new("POST", "/lots/clock/bids").json_body(json!({"amount": 1500})),
                ),
                200,
            )
            .assert_json("/leader", json!("example-bidder")),
        )
        .case(
            // Over a connection that already knows its caller the key is not
            // looked at.
            TestFixture::new(
                "session.open",
                signed(RequestSpec::operation(
                    "session.open",
                    json!({"key": "not-looked-at"}),
                )),
                200,
            )
            .assert_json("", json!("example-bidder")),
        )
        .case(
            TestFixture::new(
                "key.revoke",
                signed(RequestSpec::new("POST", "/key/revocation")),
                200,
            )
            .assert_json("", json!(0)),
        )
        .case(TestFixture::new(
            STRANGER,
            RequestSpec::new("GET", "/browser"),
            101,
        ))
        .case(
            TestFixture::new(
                "bid.too-low",
                signed(RequestSpec::operation(
                    "lots.bid",
                    json!({"lot": "clock", "amount": 1000}),
                )),
                409,
            )
            .assert_json("/code", json!("bid_too_low"))
            .assert_json("/data/price", json!(1000)),
        )
        .case(
            // The bid and the question share one connection.
            TestFixture::new(
                "outbid",
                signed(
                    RequestSpec::operation("lots.outbid", json!({"lot": "clock", "price": 1000}))
                        .before("lots.bid", json!({"lot": "clock", "amount": 2000})),
                ),
                200,
            )
            .assert_json("/price", json!(2000)),
        )
        .case(follows(
            "follow",
            RequestSpec::operation("lots.follow", json!(null)),
        ))
        .case(follows(
            "follow.sse",
            RequestSpec::new("GET", "/lots/events"),
        ))
}

/// Follow, bid, and expect to be told about the bid.
fn follows(id: &str, request: RequestSpec) -> TestFixture {
    let request = signed(request)
        .then("lots.bid", json!({"lot": "clock", "amount": 1200}))
        .events(1);
    TestFixture::new(id, request, 200)
        .assert_json("/snapshot/0/price", json!(1000))
        .assert_json("/events/0/price", json!(1200))
        .assert_json("/events/0/leader", json!("example-bidder"))
}
