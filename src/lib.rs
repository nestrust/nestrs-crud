//! Source: libs/packages/crud/src.
//!
//! Rust keeps the upstream module layout while replacing TypeScript decorators
//! and reflection with explicit metadata structs and registries.

pub mod constants;
pub mod crud;
pub mod decorators;
pub mod enums;
pub mod exceptions;
pub mod interceptors;
pub mod interfaces;
pub mod module;
#[cfg(feature = "native-http")]
mod native_http;
#[cfg(feature = "native-http")]
pub use native_http::{NativeCrudError, native_http_crud_service_resource, NativeCrudController, NativeCrudOverride, NativeCrudResource, NativeCrudAuthContext, NativeCrudService, NativeCrudServiceExecutor, NativeCrudFuture, native_crud_service_resource};
#[cfg(feature = "native-http")]
#[doc(hidden)]
pub use native_http::{native_crud_json, native_crud_response_error};
mod prepared_request;
pub mod services;
pub mod types;
pub mod util;

pub use constants::*;
pub use crud::*;
pub use crud_macros::{Crud, CrudAuth, CrudRoutes};
pub use decorators::*;
pub use enums::*;
pub use exceptions::*;
pub use interceptors::*;
pub use interfaces::*;
pub use module::*;
pub use services::*;
pub use types::*;
pub use util::*;

#[cfg(feature = "native-http")]
mod base_crud_service;
#[cfg(feature = "native-http")]
pub use base_crud_service::{BaseCrudService, CrudRepository, HttpCrudService};
#[cfg(feature = "native-http")]
mod aggregate;
#[cfg(feature = "native-http")]
pub use aggregate::{AggregateService, AggregateStore, CrudInput};
#[cfg(feature = "native-http")]
mod port_crud_service;
#[cfg(feature = "native-http")]
pub use port_crud_service::{PortBindings, PortCrudService};
