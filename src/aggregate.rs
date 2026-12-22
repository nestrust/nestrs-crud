//! Persistence contract for aggregate roots that cannot be represented by one ORM entity.
//! Stores provide domain data. The service owns dispatch, route parameters, paging,
//! body decoding, serialization, and missing-row semantics.
use crate::{BaseCrudService, PreparedCrudRequest, SerializeHelper, port_crud_service::encode};
use crud_request::Pagination;
use nest_core::HttpError;
use serde::Serialize;
use serde_json::Value;
use std::{future::Future, sync::Arc};

fn unsupported() -> HttpError {
    crate::native_http::method_not_allowed().into()
}

/// A request body decoded by the resource's declared DTO validator.
pub struct CrudInput(Value, fn(String) -> HttpError);
impl CrudInput {
    pub fn decode<T>(self, decode: fn(Value) -> Result<T, String>) -> Result<T, HttpError> {
        decode(self.0).map_err(self.1)
    }
}

/// Implement only the supported data operations. Use the ORM service directly
/// for ordinary entities. A missing row is distinct from a storage error.
pub trait AggregateStore: Send + Sync + 'static {
    type Key: Send;
    fn key(raw: &str) -> Result<Self::Key, HttpError>;
    fn invalid(message: String) -> HttpError;
    fn missing() -> HttpError {
        crate::create_crud_not_found_exception().into()
    }
    const ARRAY_WITHOUT_LIMIT: bool = false;
    const UNPAGED: bool = false;
    const SINGLETON: bool = false;

    fn list(
        &self,
        _request: PreparedCrudRequest,
        _page: Pagination,
    ) -> impl Future<Output = Result<(Vec<impl Serialize>, usize), HttpError>> + Send {
        async { Err::<(Vec<Value>, usize), _>(unsupported()) }
    }
    fn all(&self) -> impl Future<Output = Result<impl Serialize, HttpError>> + Send {
        async { Err::<Value, _>(unsupported()) }
    }
    fn singleton(&self) -> impl Future<Output = Result<impl Serialize, HttpError>> + Send {
        async { Err::<Value, _>(unsupported()) }
    }
    fn read(
        &self,
        _id: Self::Key,
    ) -> impl Future<Output = Result<Option<impl Serialize>, HttpError>> + Send {
        async { Err::<Option<Value>, _>(unsupported()) }
    }
    /// For aggregates with a shared create/update transaction.
    fn save(
        &self,
        _id: Option<Self::Key>,
        _body: CrudInput,
    ) -> impl Future<Output = Result<impl Serialize, HttpError>> + Send {
        async { Err::<Value, _>(unsupported()) }
    }
    fn insert(
        &self,
        body: CrudInput,
    ) -> impl Future<Output = Result<impl Serialize, HttpError>> + Send {
        self.save(None, body)
    }
    fn update(
        &self,
        id: Self::Key,
        body: CrudInput,
    ) -> impl Future<Output = Result<Option<impl Serialize>, HttpError>> + Send {
        async move { self.save(Some(id), body).await.map(Some) }
    }
    fn replace_singleton(
        &self,
        _body: CrudInput,
    ) -> impl Future<Output = Result<impl Serialize, HttpError>> + Send {
        async { Err::<Value, _>(unsupported()) }
    }
    fn delete(&self, _id: Self::Key) -> impl Future<Output = Result<bool, HttpError>> + Send {
        async { Err(unsupported()) }
    }
    fn remove(
        &self,
        id: Self::Key,
    ) -> impl Future<Output = Result<Option<impl Serialize>, HttpError>> + Send {
        async move { Ok(self.delete(id).await?.then_some(Value::Null)) }
    }
    fn recover(
        &self,
        _id: Self::Key,
    ) -> impl Future<Output = Result<Option<impl Serialize>, HttpError>> + Send {
        async { Err::<Option<Value>, _>(unsupported()) }
    }
}

/// The same store instance serves every supported operation of the aggregate.
pub struct AggregateService<S>(Arc<S>);
impl<S: AggregateStore> AggregateService<S> {
    pub fn new(store: S) -> Self {
        Self::from_shared(Arc::new(store))
    }
    /// Reuse the exact provider instance resolved by the dependency injector.
    pub fn from_shared(store: Arc<S>) -> Self {
        Self(store)
    }
    fn key(request: &PreparedCrudRequest) -> Result<S::Key, HttpError> {
        S::key(
            request
                .primary_str()
                .map_err(|e| S::invalid(e.to_string()))?,
        )
    }
}

impl<S: AggregateStore> BaseCrudService<HttpError> for AggregateService<S> {
    async fn get_many(&self, request: PreparedCrudRequest) -> Result<Value, HttpError> {
        if S::UNPAGED {
            return encode(self.0.all().await?);
        }
        let page = request
            .pagination()
            .map_err(|e| S::invalid(e.to_string()))?;
        let (limit, offset) = (page.limit, page.offset);
        let (rows, total) = self.0.list(request, page).await?;
        if S::ARRAY_WITHOUT_LIMIT && limit.is_none() {
            return encode(rows);
        }
        encode(SerializeHelper::page(
            rows,
            total,
            limit.unwrap_or_default() as usize,
            offset as usize,
        ))
    }
    async fn get_one(&self, request: PreparedCrudRequest) -> Result<Value, HttpError> {
        if S::SINGLETON {
            return encode(self.0.singleton().await?);
        }
        encode(
            self.0
                .read(Self::key(&request)?)
                .await?
                .ok_or_else(S::missing)?,
        )
    }
    async fn create_one(&self, _: PreparedCrudRequest, body: Value) -> Result<Value, HttpError> {
        encode(self.0.insert(CrudInput(body, S::invalid)).await?)
    }
    async fn update_one(
        &self,
        request: PreparedCrudRequest,
        body: Value,
    ) -> Result<Value, HttpError> {
        encode(
            self.0
                .update(Self::key(&request)?, CrudInput(body, S::invalid))
                .await?
                .ok_or_else(S::missing)?,
        )
    }
    async fn replace_one(&self, _: PreparedCrudRequest, body: Value) -> Result<Value, HttpError> {
        if !S::SINGLETON {
            return Err(unsupported());
        }
        encode(
            self.0
                .replace_singleton(CrudInput(body, S::invalid))
                .await?,
        )
    }
    async fn delete_one(&self, request: PreparedCrudRequest) -> Result<Value, HttpError> {
        encode(
            self.0
                .remove(Self::key(&request)?)
                .await?
                .ok_or_else(S::missing)?,
        )
    }
    async fn recover_one(&self, request: PreparedCrudRequest) -> Result<Value, HttpError> {
        encode(
            self.0
                .recover(Self::key(&request)?)
                .await?
                .ok_or_else(S::missing)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CrudRepository, ParamOption};
    use serde_json::json;

    struct Tree;
    impl AggregateStore for Tree {
        type Key = usize;
        fn key(raw: &str) -> Result<usize, HttpError> {
            raw.parse().map_err(|_| Self::invalid("id".into()))
        }
        fn invalid(_: String) -> HttpError {
            crate::create_crud_bad_request_exception().into()
        }
        async fn list(
            &self,
            _: PreparedCrudRequest,
            page: Pagination,
        ) -> Result<(Vec<impl Serialize>, usize), HttpError> {
            Ok((vec![page.offset], 9))
        }
        async fn save(
            &self,
            key: Option<usize>,
            input: CrudInput,
        ) -> Result<impl Serialize, HttpError> {
            let value =
                input.decode(|v| serde_json::from_value::<i32>(v).map_err(|e| e.to_string()))?;
            Ok((key, value))
        }
        async fn delete(&self, id: usize) -> Result<bool, HttpError> {
            Ok(id == 7)
        }
    }
    #[tokio::test]
    async fn shared_save_uses_only_the_route_key_and_validates_input() {
        let store = Arc::new(Tree);
        let rows = AggregateService::from_shared(store.clone());
        assert!(Arc::ptr_eq(&rows.0, &store));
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
        r.parsed.limit = Some(2.);
        r.parsed.offset = Some(4.);
        let page = rows.fetch_many(r.clone()).await.unwrap();
        assert_eq!(page["total"], 9);
        assert_eq!(page["page"], 3);
        assert_eq!(page["data"], json!([4]));
        assert_eq!(
            rows.insert_one(r.clone(), json!(1)).await.unwrap(),
            json!([null, 1])
        );
        assert_eq!(
            rows.patch_one(r.clone(), json!(2)).await.unwrap(),
            json!([7, 2])
        );
        assert!(rows.patch_one(r.clone(), json!("bad")).await.is_err());
        assert_eq!(rows.remove_one(r.clone()).await.unwrap(), Value::Null);
        assert!(rows.restore_one(r.clone()).await.is_err());
        r.parsed.paramsFilter.clear();
        assert!(rows.remove_one(r).await.is_err());
    }
}
