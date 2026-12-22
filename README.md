# nestrs-crud

Rust parity port for the upstream TypeScript `libs/packages/crud` package.

The crate keeps the same public module shape as upstream: constants, decorators,
enums, interceptors, interfaces, module config service, CRUD helpers, services,
and types. Runtime decorators/reflection are represented as explicit metadata
builders and registries because Rust does not have TypeScript runtime decorators.

Use `CrudRequestInterceptor::prepare` to build a typed request from query and
route parameters, CRUD options, and the trusted request context. The SeaORM and
MongoDB adapters both accept this request. The `CrudHttpException` helpers
expose the e-polaris response fields for HTTP 400 and 404.

With the `native-http` feature, `CrudRoutesFactory::native_routes` builds Nest
Core route definitions and delegates each action to an async callback. The
callback receives the prepared request and JSON body. Request context comes
from the application-provided callback, which can read trusted request
extensions. Register the generated definitions with the native controller.

## Verification

Use Rust 1.90 or later. The native HTTP feature is verified with the published
NestRS Core 0.2.3 and Common 0.1.3:

```sh
cargo test --locked --all-targets --features native-http
```

For an implicit route override, the handler must match a base route name
(e.g. `get_one_base`) or its form without `Base` (e.g. `get_one`).
For custom names, specify the route explicitly with
`#[Override("getOneBase")]`.

For a native controller with override metadata, construct
`CrudRoutesFactory::from_merged(std::any::type_name::<MyController>(), options)`
after registering the `#[CrudRoutes]` metadata, and use
`native_routes_with_overrides`. Bind each active overriding method name to a
typed application callback; an unbound or duplicate override fails startup
instead of falling through to the base callback. The original
`native_routes` API remains available for applications without that binding.

### Declarative controller resource

With `native-http`, pass `NativeCrudResource` to Core's existing controller
attribute. There is no application route adapter or manually constructed
controller:

```rust,ignore
#[Crud(model = Item)]
struct ItemsController {
    service: Arc<ItemService>,
}

#[Controller(
    path = "items",
    crud = NativeCrudResource::new(ItemsController::options, ItemsController::dispatch_base)
        .with_auth_context(trusted_auth_context)
)]
impl ItemsController {
    fn new(service: Arc<ItemService>) -> Self {
        Self { service }
    }
}

#[CrudRoutes(native)]
impl ItemsController {
    #[Override("createOneBase")]
    async fn create_one(
        &self,
        #[ParsedRequest] request: PreparedCrudRequest,
        #[ParsedBody] dto: CreateItem,
    ) -> Result<Item, CrudHttpException> {
        self.service.create_validated(request, dto).await
    }
}
```

`options` returns `MergedCrudOptions` (start with `Self::crud_options()` and
set the enabled route allowlist). The async `dispatch_base` method accepts
`self: Arc<Self>`, `CrudActions`, `PreparedCrudRequest`, and the JSON body.
It delegates to the injected service and returns `Result<Value,
CrudHttpException>`. The resource wires the controller, not the persistence
service; use your existing CRUD service or typed business methods.

The resource resolves the exact controller from Core in the current request
context, including request-scoped DI. It keeps the factory's paths, verbs,
status codes, parsing, configured auth and allowlist. Core's class-level
enhancers (including guards) apply normally. `trusted_auth_context` reads
server-authenticated request state, not client input. Override method-level
Core decorators are not synthesized by the CRUD macro.

Duplicate active overrides prevent route registration. The Core 0.2
`crud =` hook is infallible, so the resource reports invalid registration with
a descriptive bootstrap panic. Published CRUD Macros 0.1.2 provides override
callbacks only after receiving the resolved controller. Consequently, this
resource supports automatically bound overrides; an active manual/unbound
override returns a generic HTTP 500 without calling the base operation.
For applications that require manual bindings or pre-bind validation,
continue using the explicit `native_routes_for_with_fallback` API below.

### Typed native overrides

Use `#[CrudRoutes(native)]` from the matching macro release on an inherent impl.
Then build the native routes with a single call:

```rust,ignore
let routes = CrudRoutesFactory::native_routes_for(
    controller_options,
    std::sync::Arc::new(controller),
    execute_base,
    trusted_auth_context,
)?;
```

The controller may hold services obtained through application DI. An auto-bound
`#[Override]` takes an async `&self` method, with optional parameters marked
`#[ParsedRequest]` (the prepared request, or a type converted from it via
`From`) and `#[ParsedBody]` (any serde-deserializable DTO). It returns a
serializable value in `Result<_, CrudHttpException>`. A bad DTO returns HTTP
400; an output serialization failure returns a generic HTTP 500. Authentication
still comes from the trusted context callback, and the application must attach
the controller's guards and register the returned routes.

For custom bindings, use `#[ManualOverride]` alongside `#[Override]` and
`native_routes_for_with_fallback`. The fallback runs only when building an
active route without a generated callback. The existing
`native_routes_with_overrides` remains available. This does not reflect or
inject arbitrary method arguments.

## Maintainer releases

The release workflow runs the same checks as pull requests. On the upstream
`main` branch it skips versions already present in the crates.io index, including
yanked versions. For a new version it also verifies `cargo publish --locked
--dry-run`. Configure crates.io Trusted Publishing for this repository,
`release.yml`, and the GitHub environment `crates-io`. No long-lived token is required.

## Native HTTP errors in 0.2.5

Use `native_http_crud_service_resource::<ItemsController, Item>(ItemsController::options)` in the controller's `crud` option when the injected service implements `NativeCrudService<HttpError>`. Request parsing, route selection, controller resolution, guards and HTTP status selection run through the same CRUD pipeline. Use `.with_request_error(map)` for parser messages. The mapper takes a String and returns an HttpError.

The default `NativeCrudService` continues to use `CrudHttpException`. Typed overrides support both error types with `?`. Handwritten `NativeCrudOverride` callbacks use `Err(error.into())` to convert explicit errors into `NativeCrudError`. The optional create_many, replace_one and recover_one methods default to a method-not-allowed error. Exclude unwanted routes in the controller options.

See [the HTTP error integration test](tests/http_errors.rs) for a controller, injected service, override and request validation example.

Partial `NativeCrudService` implementations can implement only the actions they support. Restrict the public routes with `routes.only`. An unimplemented action returns HTTP 405 if invoked.

### Inherited native actions

With `native-http`, override only an action that needs extra behavior.
Inside an override use e.g. `self.base_get_one(request).await?` to run
repository selection, storage and presentation once. Calling `get_one` on
the same service would dispatch back into the override. Authorization
belongs in repository selection or a guard before the operation.

`PortCrudService::bind(state, parse_key, invalid_input)` connects a typed
store to a native service. Configure `not_found` and `array_without_limit`
before the relevant bindings. Supply find/count, lookup and mutation
functions using the injected state, then call `build()`. The service
extracts route keys, invokes each supplied DTO decoder, serializes results,
and maps absent records. Unbound operations including bulk insert return
405. A multi-row write must be atomic in the underlying store. See the
tests in `src/port_crud_service.rs` for a complete binding.

### Native HTTP providers

With `native-http`, `HttpCrudService(rows)` converts a native service's CRUD
exceptions to Nest HTTP errors for all eight actions. Inject one repository
and expose it through `BaseCrudService::repository`. Overrides call the
corresponding `base_*` method. Use the ORM provider directly for standard entities.

For a transactional aggregate, implement `AggregateStore` on its data adapter and
construct `AggregateService::new(store)` once. Its defaults resolve route keys,
page results, translate missing records and reject unsupported operations.
A shared `save` transaction receives `None` on insert and the route key on PATCH.
Decode the input with `CrudInput::decode` and the resource's DTO validator.
See the tested example in [aggregate.rs](src/aggregate.rs).
