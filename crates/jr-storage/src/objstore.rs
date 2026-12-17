use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream};
use object_store::path::Path;
use object_store::{GetOptions, ObjectStore, PutOptions, PutPayload};

use crate::{BlobStore, Key, StorageError};

/// Default upper bound for one storage call (including reading the whole body of a `get`).
pub const DEFAULT_OBJECT_STORE_TIMEOUT: Duration = Duration::from_secs(60);

/// [`BlobStore`] backed by any [`object_store::ObjectStore`]: S3, GCS, Azure (with the `aws`,
/// `gcp` or `azure` cargo feature), the local filesystem or memory.
///
/// Every call is wrapped in a timeout ([`DEFAULT_OBJECT_STORE_TIMEOUT`] unless set with
/// [`ObjectStoreBackend::with_timeout`]). Cloud clients also have their own connect and request
/// timeouts in `object_store::ClientOptions`; set those shorter than this outer bound.
///
/// `put` is atomic because `ObjectStore::put_opts` is: readers see the old or the new object,
/// never a mix. `list` keeps the [`BlobStore`] meaning of "prefix" (plain string prefix), even
/// though object stores list by whole path segments.
#[derive(Debug, Clone)]
pub struct ObjectStoreBackend {
    store: Arc<dyn ObjectStore>,
    timeout: Duration,
}

impl ObjectStoreBackend {
    /// Wraps `store` with the default timeout.
    pub fn new(store: Arc<dyn ObjectStore>) -> Self {
        Self {
            store,
            timeout: DEFAULT_OBJECT_STORE_TIMEOUT,
        }
    }

    /// Sets the timeout applied to each call.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The timeout applied to each call.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    async fn bounded<T, F>(&self, op: &'static str, key: &str, fut: F) -> Result<T, StorageError>
    where
        F: Future<Output = Result<T, object_store::Error>> + Send,
    {
        match tokio::time::timeout(self.timeout, fut).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(backend(op, key, e)),
            Err(_) => Err(StorageError::Timeout {
                op,
                key: key.to_owned(),
                after: self.timeout,
            }),
        }
    }
}

fn backend(op: &'static str, key: &str, e: object_store::Error) -> StorageError {
    StorageError::Backend {
        op,
        key: key.to_owned(),
        source: Box::new(e),
    }
}

fn path_of(op: &'static str, key: &Key) -> Result<Path, StorageError> {
    // `Key` only allows characters and segments that `Path::parse` accepts, so this does not
    // fail in practice; map the error anyway instead of panicking (R2).
    Path::parse(key.as_str()).map_err(|e| backend(op, key.as_str(), e.into()))
}

impl BlobStore for ObjectStoreBackend {
    async fn put(&self, key: &Key, data: Bytes) -> Result<(), StorageError> {
        let path = path_of("put", key)?;
        self.bounded(
            "put",
            key.as_str(),
            self.store
                .put_opts(&path, PutPayload::from(data), PutOptions::default()),
        )
        .await
        .map(|_| ())
    }

    async fn get(&self, key: &Key) -> Result<Option<Bytes>, StorageError> {
        let path = path_of("get", key)?;
        let store = &self.store;
        let fut = async move {
            match store.get_opts(&path, GetOptions::default()).await {
                Ok(res) => res.bytes().await.map(Some),
                Err(object_store::Error::NotFound { .. }) => Ok(None),
                Err(e) => Err(e),
            }
        };
        self.bounded("get", key.as_str(), fut).await
    }

    async fn delete(&self, key: &Key) -> Result<(), StorageError> {
        let path = path_of("delete", key)?;
        let store = &self.store;
        let fut = async move {
            let mut results = store.delete_stream(stream::once(async { Ok(path) }).boxed());
            while let Some(res) = results.next().await {
                match res {
                    Ok(_) | Err(object_store::Error::NotFound { .. }) => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        };
        self.bounded("delete", key.as_str(), fut).await
    }

    async fn list(&self, prefix: &Key) -> Result<Vec<Key>, StorageError> {
        // Object stores list whole path segments ("p" lists "p/..."), but `BlobStore::list` uses
        // plain string prefixes ("p" also matches "pq"). So list only the direct children of the
        // prefix's parent "directory" (one delimiter listing, no recursion), keep the children
        // whose names start with the prefix, and list recursively only the matching
        // subdirectories. Sibling subtrees that cannot match are never listed.
        let parent = match prefix.as_str().rsplit_once('/') {
            Some((dir, _)) => Some(Path::parse(dir).map_err(|e| backend("list", dir, e.into()))?),
            None => None,
        };
        let store = &self.store;
        let want = prefix.as_str();
        let fut = async move {
            let top = store.list_with_delimiter(parent.as_ref()).await?;
            let mut names: Vec<String> = top
                .objects
                .into_iter()
                .map(|m| String::from(m.location))
                .filter(|n| n.starts_with(want))
                .collect();
            for dir in top.common_prefixes {
                if !dir.as_ref().starts_with(want) {
                    continue;
                }
                let metas = store.list(Some(&dir)).try_collect::<Vec<_>>().await?;
                names.extend(metas.into_iter().map(|m| String::from(m.location)));
            }
            Ok(names)
        };
        let names = self.bounded("list", want, fut).await?;
        let mut out = Vec::with_capacity(names.len());
        for name in names {
            // Always true by construction; kept as a cheap guard on the invariant.
            if name.starts_with(want) {
                out.push(Key::new(name.clone()).map_err(|_| StorageError::CorruptKey(name))?);
            }
        }
        out.sort();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::pin::Pin;
    use std::task::{Context, Poll};

    use super::*;

    /// A future that never completes, to test the timeout without a network.
    struct Never;
    impl Future for Never {
        type Output = Result<(), object_store::Error>;
        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
            Poll::Pending
        }
    }

    #[tokio::test]
    async fn slow_call_times_out() {
        let b = ObjectStoreBackend::new(Arc::new(object_store::memory::InMemory::new()))
            .with_timeout(Duration::from_millis(10));
        let err = b.bounded("get", "k", Never).await.unwrap_err();
        assert!(
            matches!(err, StorageError::Timeout { op: "get", ref key, .. } if key == "k"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn backend_errors_keep_op_and_key() {
        let b = ObjectStoreBackend::new(Arc::new(object_store::memory::InMemory::new()));
        let fut = async {
            Err::<(), _>(object_store::Error::Generic {
                store: "test",
                source: "boom".into(),
            })
        };
        let err = b.bounded("put", "a/b", fut).await.unwrap_err();
        assert!(
            matches!(err, StorageError::Backend { op: "put", ref key, .. } if key == "a/b"),
            "{err}"
        );
    }
}
