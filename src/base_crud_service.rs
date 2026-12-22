//! Inherit standard operations from a repository and override only domain-specific actions.
use crate::{CrudActions, CrudHttpException, NativeCrudService, PreparedCrudRequest};
use serde_json::Value;
use std::{future::Future, pin::Pin};

type RepositoryFuture<'a, E> =
    Pin<Box<dyn Future<Output = Result<Value, E>> + Send + 'a>>;

/// Adapts any native CRUD service to the Nest HTTP error contract.
/// Keeps the underlying repository and its transaction/read policy intact.
pub struct HttpCrudService<T>(pub T);

// Keep the object-safe repository bridge and the two static contracts in sync.
// Bulk requests stay typed throughout dispatch.
macro_rules! operations {
    ($($method:ident, $base:ident => $action:ident, $call:ident $(($arg:ident: $body:ty))?;)+) => {
        /// Borrowed repository. Every native CRUD service with the same error
        /// type can be used without writing a second implementation.
        pub trait CrudRepository<E = CrudHttpException>: Send + Sync {
            $(fn $call(&self, request: PreparedCrudRequest, $($arg: $body)?) -> RepositoryFuture<'_, E>;)+
        }

        impl<T: NativeCrudService<E>, E: From<CrudHttpException> + 'static> CrudRepository<E> for T {
            $(fn $call(&self, request: PreparedCrudRequest, $($arg: $body)?) -> RepositoryFuture<'_, E> {
                Box::pin(NativeCrudService::$method(self, request, $($arg)?))
            })+
        }

        /// Implement this on the injected adapter. Select an authorized repository
        /// per request, optionally normalize the result, or override individual
        /// actions. Without a repository, non-overridden actions return HTTP 405.
        /// An override can call the matching base_* method once to run the
        /// inherited operation, including repository selection and presentation.
        pub trait BaseCrudService<E: From<CrudHttpException> + Send + 'static = CrudHttpException>:
            Send + Sync + 'static
        {
            fn repository(
                &self,
                _action: CrudActions,
                _request: &mut PreparedCrudRequest,
            ) -> impl Future<Output = Result<&dyn CrudRepository<E>, E>> + Send {
                async { Err(crate::native_http::method_not_allowed().into()) }
            }

            fn present(&self, _action: CrudActions, value: Value) -> Result<Value, E> {
                Ok(value)
            }

            $(fn $method(&self, request: PreparedCrudRequest, $($arg: $body)?)
                -> impl Future<Output = Result<Value, E>> + Send {
                self.$base(request, $($arg)?)
            }

            /// Run the inherited operation without dispatching to the override.
            fn $base(&self, mut request: PreparedCrudRequest, $($arg: $body)?)
                -> impl Future<Output = Result<Value, E>> + Send {
                async move {
                    let repo = self.repository(CrudActions::$action, &mut request).await?;
                    let value = repo.$call(request, $($arg)?).await?;
                    self.present(CrudActions::$action, value)
                }
            })+
        }

        impl<T: NativeCrudService + 'static> BaseCrudService<nest_core::HttpError> for HttpCrudService<T> {
            $(async fn $method(&self, request: PreparedCrudRequest, $($arg: $body)?) -> Result<Value, nest_core::HttpError> {
                NativeCrudService::$method(&self.0, request, $($arg)?).await.map_err(Into::into)
            })+
        }

        impl<T, E> NativeCrudService<E> for T
        where
            E: From<CrudHttpException> + Send + 'static,
            T: BaseCrudService<E>,
        {
            $(async fn $method(&self, request: PreparedCrudRequest, $($arg: $body)?) -> Result<Value, E> {
                BaseCrudService::$method(self, request, $($arg)?).await
            })+
        }
    };
}

operations! {
    get_many, base_get_many => ReadAll, fetch_many;
    get_one, base_get_one => ReadOne, fetch_one;
    create_one, base_create_one => CreateOne, insert_one(body: Value);
    create_many, base_create_many => CreateMany, insert_many(body: crate::CreateManyDto<Value>);
    update_one, base_update_one => UpdateOne, patch_one(body: Value);
    replace_one, base_replace_one => ReplaceOne, put_one(body: Value);
    delete_one, base_delete_one => DeleteOne, remove_one;
    recover_one, base_recover_one => RecoverOne, restore_one;
}
