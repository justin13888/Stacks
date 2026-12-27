//! The HTTP client `openidconnect` calls the identity provider through.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use openidconnect::{AsyncHttpClient, HttpRequest, HttpResponse};

use crate::auth::AuthError;

/// The most of a provider response Stacks reads. Discovery documents, key
/// sets and token responses are a few KiB; anything near this is not one.
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

/// A failed call to the identity provider, as `openidconnect` sees it.
#[derive(Debug, thiserror::Error)]
pub enum HttpFailure {
    #[error(transparent)]
    Transport(#[from] reqwest::Error),
    #[error("invalid HTTP message: {0}")]
    Message(#[from] openidconnect::http::Error),
    #[error("the response is larger than {MAX_RESPONSE_BYTES} bytes")]
    TooLarge,
}

/// The HTTP client `openidconnect` makes its calls through.
///
/// Redirects are never followed: OAuth 2.0 endpoints do not redirect, and
/// following one would let a compromised discovery document point Stacks at
/// an arbitrary internal URL.
#[derive(Debug, Clone)]
pub struct OidcHttp(reqwest::Client);

impl OidcHttp {
    pub fn new(timeout: Duration) -> Result<Self, AuthError> {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(timeout)
            .timeout(timeout)
            .build()
            .map(Self)
            .map_err(|e| AuthError::IdentityProvider(format!("HTTP client: {e}")))
    }
}

impl<'c> AsyncHttpClient<'c> for OidcHttp {
    type Error = HttpFailure;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, HttpFailure>> + Send + 'c>>;

    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(async move {
            let request = reqwest::Request::try_from(request)?;
            let mut response = self.0.execute(request).await?;
            let mut builder = openidconnect::http::Response::builder()
                .status(response.status())
                .version(response.version());
            for (name, value) in response.headers() {
                builder = builder.header(name, value);
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                    return Err(HttpFailure::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(builder.body(body)?)
        })
    }
}
