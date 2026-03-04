use http::Uri;

/// Returns the proxy URL only if the target is non-local.
/// Localhost addresses (127.0.0.1, localhost, ::1) bypass the proxy.
pub(crate) fn proxy_for_url(proxy: &Option<String>, url: &str) -> Option<String> {
	let proxy = proxy.as_ref()?;
	if let Ok(uri) = url.parse::<Uri>() {
		if let Some(host) = uri.host() {
			if host.starts_with("127.") || host == "localhost" || host == "::1"
				|| host == "0.0.0.0"
			{
				return None;
			}
		}
	}
	Some(proxy.clone())
}
