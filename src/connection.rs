//! Connection policy for the interactive client.
use crate::{
    cli::{Authentication, Cli},
    session::Session,
};
use anyhow::Result;
use winrm_rs::{AuthMethod, WinrmConfig, WinrmCredentials};

#[derive(Clone)]
pub struct ConnectionProfile {
    pub host: String,
    pub config: WinrmConfig,
    credentials: WinrmCredentials,
    configuration: String,
    negotiate: bool,
    directory: Option<String>,
    environment: Vec<(String, String)>,
}
impl ConnectionProfile {
    pub fn from_cli(args: &mut Cli) -> Result<Self> {
        let (host, config, credentials) = args.connection()?;
        Ok(Self {
            host,
            config,
            credentials,
            configuration: args.configuration_name.clone(),
            negotiate: args.auth == Some(Authentication::Negotiate),
            directory: args.directory.clone(),
            environment: args.environment.clone(),
        })
    }
    pub async fn connect(&self) -> Result<Session> {
        let first = Session::connect(
            self.host.clone(),
            self.config.clone(),
            self.credentials.clone(),
            self.configuration.clone(),
        )
        .await;
        let session = match first {
            Err(_) if self.negotiate && matches!(self.config.auth_method, AuthMethod::Kerberos) => {
                let mut config = self.config.clone();
                config.auth_method = AuthMethod::Ntlm;
                Session::connect(
                    self.host.clone(),
                    config,
                    self.credentials.clone(),
                    self.configuration.clone(),
                )
                .await?
            }
            other => other?,
        };
        if let Err(error) =
            crate::cli::initialize(&session, self.directory.as_deref(), &self.environment).await
        {
            let _ = session.close().await;
            return Err(error);
        }
        Ok(session)
    }
}
