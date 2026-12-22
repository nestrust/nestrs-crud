//! Typed persistence bindings for stores which are not ORM entities.
//! A binding handles domain data only. The service owns request decoding,
//! pagination, missing records, JSON conversion and method dispatch.
use crate::{BaseCrudService, CrudHttpException, PreparedCrudRequest, SerializeHelper};
use crud_request::Pagination;
use serde::Serialize;
use serde_json::Value;
use std::{future::Future, pin::Pin, sync::Arc};

type Task<E> = Pin<Box<dyn Future<Output = Result<Value, E>> + Send>>;
type Read<E> = Box<dyn Fn(PreparedCrudRequest) -> Task<E> + Send + Sync>;
type Write<E> = Box<dyn Fn(PreparedCrudRequest, Value) -> Task<E> + Send + Sync>;

pub(crate) fn encode<T: Serialize, E: From<CrudHttpException>>(value: T) -> Result<Value, E> {
    serde_json::to_value(value).map_err(|_| {
        CrudHttpException {
            status: 500,
            code: "serialization",
            key: "errors.common.internalServerError",
            message: "Response serialization failed",
        }
        .into()
    })
}

fn enabled<T, E: From<CrudHttpException>>(action: &Option<T>) -> Result<&T, E> {
    action
        .as_ref()
        .ok_or_else(|| crate::native_http::method_not_allowed().into())
}

/// A native CRUD implementation backed by a typed port. Omitted bindings return 405.
pub struct PortCrudService<E = CrudHttpException> {
    list: Option<Read<E>>,
    one: Option<Read<E>>,
    insert: Option<Write<E>>,
    patch: Option<Write<E>>,
    put: Option<Write<E>>,
    delete: Option<Read<E>>,
    restore: Option<Read<E>>,
}

impl<E: From<CrudHttpException> + Send + 'static> BaseCrudService<E> for PortCrudService<E> {
    async fn get_many(&self, req: PreparedCrudRequest) -> Result<Value, E> {
        enabled::<_, E>(&self.list)?(req).await
    }
    async fn get_one(&self, req: PreparedCrudRequest) -> Result<Value, E> {
        enabled::<_, E>(&self.one)?(req).await
    }
    async fn create_one(&self, req: PreparedCrudRequest, body: Value) -> Result<Value, E> {
        enabled::<_, E>(&self.insert)?(req, body).await
    }
    async fn update_one(&self, req: PreparedCrudRequest, body: Value) -> Result<Value, E> {
        enabled::<_, E>(&self.patch)?(req, body).await
    }
    async fn replace_one(&self, req: PreparedCrudRequest, body: Value) -> Result<Value, E> {
        enabled::<_, E>(&self.put)?(req, body).await
    }
    async fn delete_one(&self, req: PreparedCrudRequest) -> Result<Value, E> {
        enabled::<_, E>(&self.delete)?(req).await
    }
    async fn recover_one(&self, req: PreparedCrudRequest) -> Result<Value, E> {
        enabled::<_, E>(&self.restore)?(req).await
    }
}

struct Key<K, E> {
    parse: fn(&str) -> Result<K, E>,
    invalid: fn(String) -> E,
}
impl<K, E> Key<K, E> {
    fn read(&self, request: &PreparedCrudRequest) -> Result<K, E> {
        (self.parse)(
            request
                .primary_str()
                .map_err(|e| (self.invalid)(e.to_string()))?,
        )
    }
}

/// Register operations on one injected store or request-scoped group of ports.
/// Callbacks receive the same state. Keys come only from configured route parameters.
pub struct PortBindings<S, K, E> {
    state: Arc<S>,
    key: Arc<Key<K, E>>,
    missing: Arc<dyn Fn() -> E + Send + Sync>,
    array_without_limit: bool,
    service: PortCrudService<E>,
}

impl<E: From<CrudHttpException> + Send + 'static> PortCrudService<E> {
    pub fn bind<S, K>(
        state: S,
        parse: fn(&str) -> Result<K, E>,
        invalid: fn(String) -> E,
    ) -> PortBindings<S, K, E> {
        PortBindings {
            state: Arc::new(state),
            key: Arc::new(Key { parse, invalid }),
            missing: Arc::new(|| crate::create_crud_not_found_exception().into()),
            array_without_limit: false,
            service: Self {
                list: None,
                one: None,
                insert: None,
                patch: None,
                put: None,
                delete: None,
                restore: None,
            },
        }
    }
}

impl<S: Send + Sync + 'static, K: Send + 'static, E: From<CrudHttpException> + Send + 'static>
    PortBindings<S, K, E>
{
    /// Set the domain-specific 404 before binding operations.
    pub fn not_found(mut self, missing: impl Fn() -> E + Send + Sync + 'static) -> Self {
        self.missing = Arc::new(missing);
        self
    }
    /// Return a bare array for unbounded queries. Set before find_and_count.
    pub fn array_without_limit(mut self) -> Self {
        self.array_without_limit = true;
        self
    }
    pub fn build(self) -> PortCrudService<E> {
        self.service
    }

    pub fn find_and_count<T: Serialize, F>(
        mut self,
        fetch: fn(Arc<S>, PreparedCrudRequest, Pagination) -> F,
    ) -> Self
    where
        F: Future<Output = Result<(Vec<T>, usize), E>> + Send + 'static,
    {
        let state = self.state.clone();
        let invalid = self.key.invalid;
        let array = self.array_without_limit;
        self.service.list = Some(Box::new(move |req| {
            let state = state.clone();
            Box::pin(async move {
                let page = req.pagination().map_err(|e| invalid(e.to_string()))?;
                let (limit, offset) = (page.limit, page.offset);
                let (rows, total) = fetch(state, req, page).await?;
                if array && limit.is_none() {
                    return encode(rows);
                }
                encode(SerializeHelper::page(
                    rows,
                    total,
                    limit.unwrap_or_default() as usize,
                    offset as usize,
                ))
            })
        }));
        self
    }

    /// Bind a collection whose query has no CRUD pagination.
    pub fn all<T: Serialize, F>(mut self, fetch: fn(Arc<S>) -> F) -> Self
    where
        F: Future<Output = Result<T, E>> + Send + 'static,
    {
        let state = self.state.clone();
        self.service.list = Some(Box::new(move |_| {
            let result = fetch(state.clone());
            Box::pin(async move { encode(result.await?) })
        }));
        self
    }
    /// Bind an unkeyed singleton resource.
    pub fn singleton<T: Serialize, F>(mut self, fetch: fn(Arc<S>) -> F) -> Self
    where
        F: Future<Output = Result<T, E>> + Send + 'static,
    {
        let state = self.state.clone();
        self.service.one = Some(Box::new(move |_| {
            let result = fetch(state.clone());
            Box::pin(async move { encode(result.await?) })
        }));
        self
    }

    fn keyed<T: Serialize, F>(&self, fetch: fn(Arc<S>, K) -> F) -> Read<E>
    where
        F: Future<Output = Result<Option<T>, E>> + Send + 'static,
    {
        let state = self.state.clone();
        let key = self.key.clone();
        let missing = self.missing.clone();
        Box::new(move |req| {
            let id = key.read(&req);
            let state = state.clone();
            let missing = missing.clone();
            Box::pin(async move { encode(fetch(state, id?).await?.ok_or_else(|| missing())?) })
        })
    }
    pub fn find<T: Serialize, F>(mut self, fetch: fn(Arc<S>, K) -> F) -> Self
    where
        F: Future<Output = Result<Option<T>, E>> + Send + 'static,
    {
        self.service.one = Some(self.keyed(fetch));
        self
    }
    pub fn restore<T: Serialize, F>(mut self, fetch: fn(Arc<S>, K) -> F) -> Self
    where
        F: Future<Output = Result<Option<T>, E>> + Send + 'static,
    {
        self.service.restore = Some(self.keyed(fetch));
        self
    }
    /// Use for a delete which returns the removed record or a custom result.
    pub fn remove<T: Serialize, F>(mut self, fetch: fn(Arc<S>, K) -> F) -> Self
    where
        F: Future<Output = Result<Option<T>, E>> + Send + 'static,
    {
        self.service.delete = Some(self.keyed(fetch));
        self
    }
    /// Delete by route key. A zero affected row count maps to not found.
    pub fn delete<F>(mut self, delete: fn(Arc<S>, K) -> F) -> Self
    where
        F: Future<Output = Result<bool, E>> + Send + 'static,
    {
        let state = self.state.clone();
        let key = self.key.clone();
        let missing = self.missing.clone();
        self.service.delete = Some(Box::new(move |req| {
            let id = key.read(&req);
            let state = state.clone();
            let missing = missing.clone();
            Box::pin(async move {
                if delete(state, id?).await? {
                    Ok(Value::Null)
                } else {
                    Err(missing())
                }
            })
        }));
        self
    }

    fn unkeyed_write<D: Send + 'static, T: Serialize, F>(
        &self,
        decode: fn(Value) -> Result<D, String>,
        save: fn(Arc<S>, D) -> F,
    ) -> Write<E>
    where
        F: Future<Output = Result<T, E>> + Send + 'static,
    {
        let state = self.state.clone();
        let invalid = self.key.invalid;
        Box::new(move |_, body| {
            let state = state.clone();
            Box::pin(async move { encode(save(state, decode(body).map_err(invalid)?).await?) })
        })
    }
    pub fn insert<D: Send + 'static, T: Serialize, F>(
        mut self,
        decode: fn(Value) -> Result<D, String>,
        save: fn(Arc<S>, D) -> F,
    ) -> Self
    where
        F: Future<Output = Result<T, E>> + Send + 'static,
    {
        self.service.insert = Some(self.unkeyed_write(decode, save));
        self
    }
    pub fn put_singleton<D: Send + 'static, T: Serialize, F>(
        mut self,
        decode: fn(Value) -> Result<D, String>,
        save: fn(Arc<S>, D) -> F,
    ) -> Self
    where
        F: Future<Output = Result<T, E>> + Send + 'static,
    {
        self.service.put = Some(self.unkeyed_write(decode, save));
        self
    }
    pub fn patch<D: Send + 'static, T: Serialize, F>(
        mut self,
        decode: fn(Value) -> Result<D, String>,
        save: fn(Arc<S>, K, D) -> F,
    ) -> Self
    where
        F: Future<Output = Result<Option<T>, E>> + Send + 'static,
    {
        let state = self.state.clone();
        let key = self.key.clone();
        let missing = self.missing.clone();
        self.service.patch = Some(Box::new(move |req, body| {
            let state = state.clone();
            let id = key.read(&req);
            let invalid = key.invalid;
            let missing = missing.clone();
            Box::pin(async move {
                encode(
                    save(state, id?, decode(body).map_err(invalid)?)
                        .await?
                        .ok_or_else(|| missing())?,
                )
            })
        }));
        self
    }
    /// Bind create and patch to a single atomic store operation.
    pub fn save<D: Send + 'static, T: Serialize, F>(
        mut self,
        decode: fn(Value) -> Result<D, String>,
        save: fn(Arc<S>, Option<K>, D) -> F,
    ) -> Self
    where
        F: Future<Output = Result<T, E>> + Send + 'static,
    {
        let bind = |update: bool| -> Write<E> {
            let state = self.state.clone();
            let key = self.key.clone();
            Box::new(move |req, body| {
                let state = state.clone();
                let id = if update {
                    key.read(&req).map(Some)
                } else {
                    Ok(None)
                };
                let invalid = key.invalid;
                Box::pin(
                    async move { encode(save(state, id?, decode(body).map_err(invalid)?).await?) },
                )
            })
        };
        self.service.insert = Some(bind(false));
        self.service.patch = Some(bind(true));
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CrudActions, CrudRepository, ParamOption};
    use serde_json::json;

    fn request() -> PreparedCrudRequest {
        let mut r = PreparedCrudRequest {
            parsed: Default::default(),
            options: Default::default(),
        };
        r.options.params.insert(
            "id".into(),
            ParamOption {
                primary: true,
                ..Default::default()
            },
        );
        r.parsed.paramsFilter.push(
            serde_json::from_value(json!({"field":"id","operator":"$eq","value":"7"})).unwrap(),
        );
        r.parsed.search = Some(json!({"id":"9"}));
        r
    }
    fn store() -> PortCrudService {
        PortCrudService::bind(
            42,
            |s| {
                s.parse::<usize>()
                    .map_err(|_| crate::create_crud_bad_request_exception())
            },
            |_| crate::create_crud_bad_request_exception(),
        )
        .find_and_count(|state, _, p| async move { Ok((vec![*state], p.offset as usize + 1)) })
        .find(|state, id| async move { Ok(Some(json!([*state, id]))) })
        .save(
            |v| serde_json::from_value::<i32>(v).map_err(|e| e.to_string()),
            |_, key, n| async move { Ok((key, n)) },
        )
        .delete(|_, _| async { Ok(false) })
        .build()
    }
    struct Service(PortCrudService);
    impl BaseCrudService for Service {
        async fn repository(
            &self,
            action: CrudActions,
            _: &mut PreparedCrudRequest,
        ) -> Result<&dyn CrudRepository, CrudHttpException> {
            assert_eq!(action, CrudActions::ReadOne);
            Ok(&self.0)
        }
        fn present(&self, _: CrudActions, value: Value) -> Result<Value, CrudHttpException> {
            Ok(json!({"data":value}))
        }
        async fn get_one(&self, r: PreparedCrudRequest) -> Result<Value, CrudHttpException> {
            let row = self.base_get_one(r).await?;
            Ok(json!({"custom":row}))
        }
    }
    #[tokio::test]
    async fn override_inherits_authorized_operation_and_presentation_once() {
        let service = Service(store());
        let erased: &dyn crate::NativeCrudService = &service;
        assert_eq!(
            erased.fetch_one(request()).await.unwrap(),
            json!({"custom":{"data":[42,7]}})
        );
    }
    #[tokio::test]
    async fn keys_pagination_and_validation_are_owned_by_the_service() {
        let service = store();
        let mut r = request();
        r.parsed.limit = Some(2.);
        r.parsed.offset = Some(4.);
        let page = service.fetch_many(r.clone()).await.unwrap();
        assert_eq!(page["page"], 3);
        assert_eq!(page["total"], 5);
        assert_eq!(page["data"], json!([42]));
        assert_eq!(
            service.insert_one(r.clone(), json!(1)).await.unwrap(),
            json!([null, 1])
        );
        assert_eq!(
            service.patch_one(r.clone(), json!(2)).await.unwrap(),
            json!([7, 2])
        );
        assert_eq!(
            service
                .patch_one(r.clone(), json!("bad"))
                .await
                .unwrap_err()
                .status,
            400
        );
        assert_eq!(service.remove_one(r.clone()).await.unwrap_err().status, 404);
        assert_eq!(
            service.restore_one(r.clone()).await.unwrap_err().status,
            405
        );
        r.parsed.paramsFilter.clear();
        assert_eq!(service.fetch_one(r).await.unwrap_err().status, 400);
    }
}
