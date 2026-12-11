//! REST and native gRPC pricing over one domain resource and verified identity.
use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationMethod, AuthorizationError, AuthorizationPolicy, IssuerId, Permission,
        PrincipalId, ResourceContext, ResourceId, ResourceKind, SubjectId, TenantId,
    },
    axum::{
        extract::{Path, Query, State},
        http::StatusCode,
        Extension, Json,
    },
    core::{Registry, Resource, ResourceError, ResourceKey},
    grpc::{GrpcContext, GrpcServicePolicy, GrpcStream},
    secrets::{EnvironmentSecretProvider, SecretProvider, SecretRef},
    Access, Api, ApiError, AppState, Authenticator, Endpoint, HttpMethod, PrincipalContext,
    RoutePolicy,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};
use tonic::{Request, Response, Status, Streaming};

pub mod proto {
    tonic::include_proto!("apikit.examples.pricing.v1");
}

use proto::{
    pricing_server::{Pricing, PricingServer},
    ListQuotesRequest, QuoteReply, QuoteRequest, QuoteTotal,
};

pub const FILE_DESCRIPTOR_SET: &[u8] = tonic::include_file_descriptor_set!("pricing_descriptor");
pub const SERVICE_NAME: &str = "apikit.examples.pricing.v1.Pricing";
pub const PRICE_BOOK: ResourceKey<PriceBook> = ResourceKey::new("price-book");

/// Domain output. Neither the REST nor protobuf representation owns the rules.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Quote {
    pub product_id: String,
    pub quantity: u32,
    pub unit_price_minor: u64,
    pub total_minor: u64,
}

#[derive(Debug)]
pub enum QuoteError {
    InvalidQuantity,
    NotFound,
    Forbidden(AuthorizationError),
    Overflow,
}

impl From<QuoteError> for ApiError {
    fn from(error: QuoteError) -> Self {
        match error {
            QuoteError::InvalidQuantity => Self::invalid("Quantity must be between 1 and 1000."),
            QuoteError::NotFound => Self::new(
                StatusCode::NOT_FOUND,
                "product_not_found",
                "Product not found.",
            ),
            QuoteError::Forbidden(error) => error.into(),
            QuoteError::Overflow => Self::invalid("Quote exceeds the supported total."),
        }
    }
}

impl From<QuoteError> for Status {
    fn from(error: QuoteError) -> Self {
        match error {
            QuoteError::InvalidQuantity => Self::invalid_argument("quantity_invalid"),
            QuoteError::NotFound => Self::not_found("product_not_found"),
            QuoteError::Forbidden(
                AuthorizationError::Unauthenticated | AuthorizationError::Expired,
            ) => Self::unauthenticated("authentication_required"),
            QuoteError::Forbidden(_) => Self::permission_denied("quote_access_denied"),
            QuoteError::Overflow => Self::out_of_range("quote_total_exceeded"),
        }
    }
}

impl From<Quote> for QuoteReply {
    fn from(quote: Quote) -> Self {
        Self {
            product_id: quote.product_id,
            quantity: quote.quantity,
            unit_price_minor: quote.unit_price_minor,
            total_minor: quote.total_minor,
        }
    }
}

struct Product {
    unit_price_minor: u64,
    tenant: TenantId,
}

/// Authoritative in-memory catalog. Consumers cannot set its tenant through metadata.
pub struct PriceBook {
    products: BTreeMap<&'static str, Product>,
}

impl PriceBook {
    pub fn quote(
        &self,
        principal: &PrincipalContext,
        product_id: &str,
        quantity: u32,
    ) -> Result<Quote, QuoteError> {
        if !(1..=1000).contains(&quantity) {
            return Err(QuoteError::InvalidQuantity);
        }
        let product = self.products.get(product_id).ok_or(QuoteError::NotFound)?;
        let resource = ResourceContext::new(
            ResourceKind::new("product").expect("static resource kind"),
            ResourceId::new(product_id).expect("catalog product identifier"),
        )
        .tenant(product.tenant.clone());
        AuthorizationPolicy::authenticated()
            .same_tenant()
            .require_permission(Permission::new("quotes:read").expect("static permission"))
            .authorize(principal, Some(&resource))
            .map_err(QuoteError::Forbidden)?;
        let total_minor = product
            .unit_price_minor
            .checked_mul(u64::from(quantity))
            .ok_or(QuoteError::Overflow)?;
        Ok(Quote {
            product_id: product_id.to_owned(),
            quantity,
            unit_price_minor: product.unit_price_minor,
            total_minor,
        })
    }

    fn visible_ids(&self, principal: &PrincipalContext) -> Vec<&'static str> {
        self.products
            .iter()
            .filter(|(_, product)| Some(&product.tenant) == principal.tenant())
            .map(|(id, _)| *id)
            .collect()
    }
}

pub struct PriceBookResource;

#[async_trait]
impl Resource for PriceBookResource {
    type Handle = PriceBook;

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        let product = |tenant, price| Product {
            tenant: TenantId::new(tenant).expect("static catalog tenant"),
            unit_price_minor: price,
        };
        Ok(PriceBook {
            products: BTreeMap::from([
                ("coffee", product("tenant-a", 1250)),
                ("tea", product("tenant-a", 700)),
                ("private", product("tenant-b", 900)),
            ]),
        })
    }

    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        Ok(())
    }

    async fn health(&self, _: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        Ok(Some(()))
    }
}

#[derive(Deserialize)]
struct QuoteQuery {
    quantity: u32,
}

async fn rest_quote(
    State(state): State<AppState>,
    Extension(principal): Extension<PrincipalContext>,
    Path(product_id): Path<String>,
    Query(query): Query<QuoteQuery>,
) -> Result<Json<Quote>, ApiError> {
    let book = PRICE_BOOK
        .get(state.resources())
        .ok_or_else(ApiError::internal)?;
    book.quote(&principal, &product_id, query.quantity)
        .map(Json)
        .map_err(Into::into)
}

#[derive(Clone)]
pub struct PricingService;

fn book_and_principal(context: &GrpcContext) -> Result<(Arc<PriceBook>, PrincipalContext), Status> {
    let book = PRICE_BOOK
        .get(context.state().resources())
        .ok_or_else(|| Status::unavailable("price_book_unavailable"))?;
    let principal = context
        .principal()
        .cloned()
        .ok_or_else(|| Status::unauthenticated("authentication_required"))?;
    Ok((book, principal))
}

#[tonic::async_trait]
impl Pricing for PricingService {
    async fn get_quote(
        &self,
        request: Request<QuoteRequest>,
    ) -> Result<Response<QuoteReply>, Status> {
        let context = GrpcContext::from_request(&request)?;
        let (book, principal) = book_and_principal(&context)?;
        let request = request.into_inner();
        let quote = book.quote(&principal, &request.product_id, request.quantity)?;
        Ok(Response::new(quote.into()))
    }

    type ListQuotesStream = GrpcStream<QuoteReply>;

    async fn list_quotes(
        &self,
        request: Request<ListQuotesRequest>,
    ) -> Result<Response<Self::ListQuotesStream>, Status> {
        let context = GrpcContext::from_request(&request)?;
        let (book, principal) = book_and_principal(&context)?;
        let quantity = request.into_inner().quantity;
        let ids = book.visible_ids(&principal);
        // This producer is owned by the existing application TaskSupervisor.
        // Two queued protobuf messages is an explicit, finite application bound.
        let stream = context.spawn_stream(2, move |sender| async move {
            for product_id in ids {
                sender
                    .send(book.quote(&principal, product_id, quantity)?.into())
                    .await?;
            }
            Ok(())
        })?;
        Ok(Response::new(stream))
    }

    async fn sum_quotes(
        &self,
        request: Request<Streaming<QuoteRequest>>,
    ) -> Result<Response<QuoteTotal>, Status> {
        let context = GrpcContext::from_request(&request)?;
        let (book, principal) = book_and_principal(&context)?;
        let mut input = request.into_inner();
        let mut total = QuoteTotal {
            count: 0,
            total_minor: 0,
        };
        while let Some(request) = context.run(input.message()).await? {
            let quote = book.quote(&principal, &request.product_id, request.quantity)?;
            total.count = total
                .count
                .checked_add(1)
                .ok_or_else(|| Status::out_of_range("quote_count_exceeded"))?;
            total.total_minor = total
                .total_minor
                .checked_add(quote.total_minor)
                .ok_or_else(|| Status::out_of_range("quote_total_exceeded"))?;
        }
        Ok(Response::new(total))
    }

    type ExchangeQuotesStream = GrpcStream<QuoteReply>;

    async fn exchange_quotes(
        &self,
        request: Request<Streaming<QuoteRequest>>,
    ) -> Result<Response<Self::ExchangeQuotesStream>, Status> {
        let context = GrpcContext::from_request(&request)?;
        let (book, principal) = book_and_principal(&context)?;
        let mut input = request.into_inner();
        let operation = context.clone();
        let stream = context.spawn_stream(2, move |sender| async move {
            while let Some(request) = operation.run(input.message()).await? {
                sender
                    .send(
                        book.quote(&principal, &request.product_id, request.quantity)?
                            .into(),
                    )
                    .await?;
            }
            Ok(())
        })?;
        Ok(Response::new(stream))
    }
}

pub fn principal() -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("pricing-example").unwrap(),
            SubjectId::new("pricing-client").unwrap(),
        ),
        Some(TenantId::new("tenant-a").unwrap()),
        [],
        [Permission::new("quotes:read").unwrap()],
        AuthenticationMethod::ApiKey,
        None,
    )
    .expect("static verified credential assignment")
}

pub fn authenticator(provider: Arc<dyn SecretProvider>) -> ApiKeyAuthenticator {
    ApiKeyAuthenticator::new(
        "x-api-key",
        provider,
        vec![ApiKeyCredential::new(
            SecretRef::parse("env:APIKIT_GRPC_KEY").unwrap(),
            principal(),
        )],
    )
    .expect("static API-key configuration")
}

pub fn grpc_policy() -> GrpcServicePolicy {
    GrpcServicePolicy::new(Access::Permission("quotes:read".into()))
        .message_limits(64 * 1024, 64 * 1024)
        .route_policy(
            RoutePolicy::new().authorization(AuthorizationPolicy::authenticated().require_tenant()),
        )
}

pub fn factory_with_auth(authenticator: impl Authenticator, policy: GrpcServicePolicy) -> Api {
    Api::new("REST and gRPC pricing")
        .isolated_test_environment(true)
        .authenticator(authenticator)
        .resource(PRICE_BOOK.spec(PriceBookResource))
        .route_with_policy(
            Endpoint::new(
                HttpMethod::Get,
                "/v1/quotes/{product_id}",
                Access::Permission("quotes:read".into()),
                200,
            ),
            &RoutePolicy::new()
                .authorization(AuthorizationPolicy::authenticated().require_tenant()),
            rest_quote,
        )
        .grpc_service(apikit::grpc_service!(
            FILE_DESCRIPTOR_SET,
            policy,
            |_state: AppState| PricingServer::new(PricingService)
        ))
        .expect("generated service and descriptor agree")
}

pub fn factory() -> Api {
    factory_with_auth(
        authenticator(Arc::new(EnvironmentSecretProvider)),
        grpc_policy(),
    )
}
