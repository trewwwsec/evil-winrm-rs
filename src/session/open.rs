//! Client credential preparation and PSRP runspace negotiation.
use super::{Output, host::HostBuffer, limits::OutputBudget, transport::Transport};
#[cfg(feature = "kerberos")]
use anyhow::Context;
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use psrp_rs::{Pipeline, RunspacePool};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::{error::Error, fmt, io};
use winrm_rs::{WinrmClient, WinrmConfig, WinrmCredentials, WinrmError};
pub(super) struct PreparedClient {
    pub client: WinrmClient,
    _keytab_cache: Option<tempfile::NamedTempFile>,
    pub max_send_bytes: usize,
}
pub(super) struct OpenedRunspace {
    pub pool: RunspacePool<Transport>,
    pub jea: bool,
    pub initial_functions: Vec<String>,
    pub live_receive: Arc<AtomicBool>,
}
pub(super) async fn client(
    host: &str,
    config: WinrmConfig,
    credentials: WinrmCredentials,
) -> Result<PreparedClient> {
    let mut config = config;
    #[cfg(feature = "kerberos")]
    let keytab_cache = if let Some(path) = config.kerberos_keytab.take() {
        use std::io::Write;
        let mut cache = tempfile::NamedTempFile::new()?;
        let principal = if credentials.username.contains('@') {
            credentials.username.clone()
        } else {
            format!(
                "{}@{}",
                credentials.username,
                config
                    .kerberos_realm
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .context("--keytab requires a UPN or --realm")?
            )
        };
        let bytes = zeroize::Zeroizing::new(
            kerberos_cache::login_keytab(std::path::Path::new(&path), &principal).await?,
        );
        cache.write_all(&bytes)?;
        cache.flush()?;
        config.kerberos_ccache = Some(cache.path().to_string_lossy().into_owned());
        Some(cache)
    } else {
        None
    };
    if matches!(config.auth_method, winrm_rs::AuthMethod::Kerberos)
        && config.kerberos_hostname.is_none()
        && let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>()
        && let Ok(Ok(name)) =
            tokio::task::spawn_blocking(move || dns_lookup::lookup_addr(&ip)).await
    {
        config.kerberos_hostname = Some(name.trim_end_matches('.').to_ascii_lowercase());
    }
    let max_send_bytes = (config.max_envelope_size as usize).saturating_sub(8192) / 4 * 3;
    let client = WinrmClient::new(config, credentials)?;
    #[cfg(not(feature = "kerberos"))]
    let keytab_cache: Option<tempfile::NamedTempFile> = None;
    Ok(PreparedClient {
        client,
        _keytab_cache: keytab_cache,
        max_send_bytes,
    })
}

pub(super) async fn runspace(
    prepared: &PreparedClient,
    host: &str,
    configuration: &str,
    host_buffer: Arc<HostBuffer>,
    output_budget: Arc<OutputBudget>,
) -> Result<OpenedRunspace> {
    let (id, fragments) =
        RunspacePool::<Transport>::build_creation_fragments_with_host(1, 1, host_buffer.as_ref())?;
    let uri = format!("http://schemas.microsoft.com/powershell/{configuration}");
    let shell = prepared
        .client
        .open_psrp_shell(host, &B64.encode(fragments), &uri)
        .await?;
    let command_id = shell.shell_id().into();
    let live_receive = Arc::new(AtomicBool::new(false));
    let transport = Transport {
        shell: Some(shell.into_owned()),
        command_id,
        pending_receive: None,
        stop: super::stop::StopRequest::default(),
        max_send_bytes: prepared.max_send_bytes,
        output_budget: output_budget.clone(),
        live_receive: live_receive.clone(),
        receive_after: None,
    };
    let mut pool =
        RunspacePool::open_from_transport_with_host(transport, id, 1, 1, host_buffer.clone())
            .await?;
    // Endpoint names do not describe their policy: PowerShell.7
    // and other named endpoints can provide FullLanguage. A
    // restricted endpoint rejects this read-only script; retain
    // that failure so its runspace remains usable for cmdlets.
    let capability = Pipeline::new("$ExecutionContext.SessionState.LanguageMode.ToString()")
        .retaining_failed_output()
        .run_all_streams(&mut pool)
        .await;
    let result = match capability {
        Ok(result) => result,
        Err(error) => {
            let _ = pool.close().await;
            return Err(error.into());
        }
    };
    let mut mode = Output::default();
    mode.append(result);
    let jea = mode.failed || !mode.errors.is_empty() || mode.stdout.trim() != "FullLanguage";
    let mut initial_functions = Output::default();
    if !jea {
        initial_functions.append(
            Pipeline::new("Get-ChildItem Function: | Select-Object -ExpandProperty Name")
                .retaining_failed_output()
                .run_all_streams(&mut pool)
                .await?,
        );
    }
    let initial_functions = initial_functions
        .checked()?
        .lines()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    Ok(OpenedRunspace {
        pool,
        jea,
        initial_functions,
        live_receive,
    })
}

/// Stable diagnostic categories emitted in the CLI's JSON output.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ConnectionErrorCode {
    DnsResolution,
    TcpConnect,
    TlsHandshake,
    Authentication,
    Timeout,
    Connection,
    HttpRequest,
}

impl ConnectionErrorCode {
    pub(crate) fn from_error(error: &anyhow::Error) -> Option<Self> {
        error
            .downcast_ref::<ClassifiedConnectionError>()
            .map(|failure| failure.code)
    }
}

#[derive(Debug)]
struct ClassifiedConnectionError {
    code: ConnectionErrorCode,
    message: String,
}

impl fmt::Display for ClassifiedConnectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for ClassifiedConnectionError {}

pub(super) fn connection_error(
    host: &str,
    port: u16,
    use_tls: bool,
    error: anyhow::Error,
) -> anyhow::Error {
    use ConnectionErrorCode as Code;

    let scheme = if use_tls { "https" } else { "http" };
    let endpoint = if host.contains(':') && !host.starts_with('[') {
        format!("{scheme}://[{}]:{port}", host.escape_debug())
    } else {
        format!("{scheme}://{}:{port}", host.escape_debug())
    };
    let (code, message) = match error.downcast_ref::<WinrmError>() {
        Some(WinrmError::Http(http)) => http_connection_error(http, &endpoint),
        Some(WinrmError::TcpConnect(cause)) => (
            Code::TcpConnect,
            format!("TCP connection to {endpoint} failed: {cause}"),
        ),
        Some(WinrmError::TlsHandshake(cause)) => (
            Code::TlsHandshake,
            format!("TLS handshake while connecting to {endpoint} failed: {cause}"),
        ),
        // Some authentication errors carry an arbitrary server response body.
        // Do not echo it, since it may contain credentials or tokens.
        Some(WinrmError::AuthFailed(_) | WinrmError::Ntlm(_) | WinrmError::CredSsp(_)) => (
            Code::Authentication,
            format!("WinRM authentication negotiation failed at {endpoint}"),
        ),
        _ => return error.context(format!("opening WinRM session at {endpoint}")),
    };
    ClassifiedConnectionError { code, message }.into()
}

fn http_connection_error(error: &reqwest::Error, endpoint: &str) -> (ConnectionErrorCode, String) {
    use ConnectionErrorCode as Code;

    if let Some(status) = error.status() {
        return match status.as_u16() {
            401 | 403 => (
                Code::Authentication,
                format!("WinRM authentication failed at {endpoint}: HTTP {status}"),
            ),
            _ => (
                Code::HttpRequest,
                format!("WinRM request to {endpoint} returned HTTP {status}"),
            ),
        };
    }
    if error.is_dns() {
        return (
            Code::DnsResolution,
            format!("DNS lookup failed for WinRM endpoint {endpoint}"),
        );
    }

    let mut source = error.source();
    let mut socket_error = None;
    while let Some(cause) = source {
        let io_error = cause.downcast_ref::<io::Error>();
        if let Some(tls_error) = cause.downcast_ref::<rustls::Error>() {
            return (
                Code::TlsHandshake,
                format!("TLS handshake while connecting to {endpoint} failed: {tls_error}"),
            );
        }
        if let Some(io_error) = io_error.filter(|io| io.raw_os_error().is_some()) {
            socket_error = Some(io_error);
        }
        // io::Error::source delegates to the inner error's source, which can
        // skip nested wrappers or the Rustls error itself.
        source = io_error
            .and_then(io::Error::get_ref)
            .map(|inner| inner as &dyn Error)
            .or_else(|| cause.source());
    }

    match (error.is_connect(), error.is_timeout(), socket_error) {
        (true, true, _) => (
            Code::Timeout,
            format!("Connection to WinRM endpoint {endpoint} timed out"),
        ),
        (true, false, Some(socket_error)) => (
            Code::TcpConnect,
            format!("TCP connection to {endpoint} failed: {socket_error}"),
        ),
        (true, false, None) => (
            Code::Connection,
            format!("Connection to WinRM endpoint {endpoint} failed"),
        ),
        (false, true, _) => (
            Code::Timeout,
            format!("WinRM request to {endpoint} timed out"),
        ),
        (false, false, _) => (
            Code::HttpRequest,
            format!("WinRM HTTP request to {endpoint} failed"),
        ),
    }
}
