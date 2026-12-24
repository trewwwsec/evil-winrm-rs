//! Opted-in Windows administration and restricted-endpoint checks.
use anyhow::{Context, Result};
use evil_winrm_rs::{command::quote, transfer};
use tokio_util::sync::CancellationToken;
#[path = "support/windows.rs"]
mod windows;
use windows::connect;

#[tokio::test]
#[ignore = "requires dedicated WINRM_CONFIGURATION with MaxShellsPerUser=2 and no other sessions"]
async fn quota_rejection_explicit_close_and_drop_cleanup() -> Result<()> {
    let first = connect().await?;
    let second = connect().await?;
    assert!(!first.jea, "use a full-language quota fixture endpoint");
    let rejected = match connect().await {
        Ok(session) => {
            session.close().await?;
            first.close().await?;
            second.close().await?;
            anyhow::bail!("quota endpoint allowed a third shell")
        }
        Err(error) => error,
    };
    let message = format!("{rejected:#}").to_ascii_lowercase();
    assert!(
        message.contains("quota") || message.contains("maximum") || message.contains("concurrent"),
        "unexpected quota error: {message}"
    );
    first.close().await?;
    let replacement = connect().await?;
    assert_eq!(
        replacement.raw("'slot reused after close'").await?.trim(),
        "slot reused after close"
    );
    drop(second);
    let mut after_drop = None;
    for _ in 0..20 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        if let Ok(session) = connect().await {
            after_drop = Some(session);
            break;
        }
    }
    let after_drop = after_drop.context("dropped session did not release its server quota slot")?;
    for _ in 0..10 {
        replacement.raw("'still isolated'").await?;
        after_drop.raw("'still usable'").await?;
    }
    replacement.close().await?;
    after_drop.close().await?;
    for _ in 0..10 {
        connect().await?.close().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Windows; waits 85 seconds beyond a requested 60-second idle timeout"]
async fn idle_keepalive_beyond_server_timeout() -> Result<()> {
    let session = windows::connect_with_idle_timeout(Some(60)).await?;
    let test = async {
        session
            .raw("$global:ewrIdleState='retained after idle'")
            .await?;
        tokio::time::sleep(std::time::Duration::from_secs(85)).await;
        anyhow::ensure!(session.is_open(), "session closed during idle period");
        anyhow::ensure!(
            session.raw("$global:ewrIdleState").await?.trim() == "retained after idle",
            "idle session lost its state"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let closed = session.close().await;
    test?;
    closed
}

#[tokio::test]
#[ignore = "requires a Windows administrator lab; creates a stopped temporary service"]
async fn scripts_services_transcripts_and_wildcards() -> Result<()> {
    use clap::Parser;
    use evil_winrm_rs::{cli::Cli, shell::execute_line};
    let session = connect().await?;
    let local = tempfile::tempdir()?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let service = format!("EwrLab{id}");
    let remote = session
        .raw(&format!(
            "Join-Path ([IO.Path]::GetTempPath()) 'ewr-functions-{id}'"
        ))
        .await?
        .trim()
        .to_owned();
    let args = Cli::try_parse_from([
        "test",
        "-i",
        "unused",
        "--no-colors",
        "--scripts",
        local.path().to_str().context("UTF-8 temporary path")?,
    ])?;
    let transcript = local.path().join("transcript.log");
    let mut log = Some(std::fs::File::create(&transcript)?);
    let test = async {
        session.raw(&format!("[IO.Directory]::CreateDirectory({}) | Out-Null; New-Service -Name {} -BinaryPathName '\"C:\\Program Files\\EwrLab\\never-started.exe\"' -StartupType Manual | Out-Null",quote(&remote),quote(&service))).await?;
        let script = local.path().join("script with spaces.ps1");
        std::fs::write(&script, "function Test-EwrLoadedFunction { 'héllo 世界' }")?;
        execute_line(&session, "loadps 'script with spaces.ps1'", &args, &mut log).await?;
        assert_eq!(session.raw("Test-EwrLoadedFunction").await?.trim(), "héllo 世界");
        std::fs::write(&script, "$ewrRunScope = 'local'; Write-Output 'runps output'")?;
        execute_line(&session, "runps 'script with spaces.ps1'", &args, &mut log).await?;
        assert_eq!(session.raw("$null -eq (Get-Variable ewrRunScope -ErrorAction SilentlyContinue)").await?.trim().to_ascii_lowercase(), "true");
        let utf16: Vec<_> = [0xff, 0xfe].into_iter().chain("function Test-EwrUtf16 { 'UTF16 世界' }".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        std::fs::write(local.path().join("unicode.ps1"), utf16)?;
        execute_line(&session, "unicode.ps1", &args, &mut log).await?;
        assert_eq!(session.raw("Test-EwrUtf16").await?.trim(), "UTF16 世界");
        let large = format!("#{}\n'large Windows script'", "padding".repeat(40_000));
        assert_eq!(session.raw(&large).await?.trim(), "large Windows script");
        execute_line(&session, "services", &args, &mut log).await?;
        execute_line(&session, "menu", &args, &mut log).await?;
        execute_line(&session, "$VerbosePreference='Continue'; $DebugPreference='Continue'; Write-Output 'transcript stdout'; Write-Warning 'transcript warning'; Write-Verbose 'transcript verbose'; Write-Debug 'transcript debug'; Write-Information 'transcript information'; Write-Error 'transcript error'", &args, &mut log).await.expect_err("the shell must report a remote error");
        let text = std::fs::read_to_string(&transcript)?;
        for expected in [&service, "Stopped", "True", "Test-EwrLoadedFunction", "transcript stdout", "Warning: transcript warning", "Verbose: transcript verbose", "Debug: transcript debug", "Information: transcript information", "Error: transcript error", "runps output"] {
            anyhow::ensure!(text.contains(expected), "transcript is missing {expected}");
        }
        for (name, bytes) in [("a's 世界.txt", b"first".as_slice()), ("second.txt", b"second"), ("excluded.bin", b"excluded")] {
            let input = local.path().join(name);
            std::fs::write(&input, bytes)?;
            transfer::upload(&session, &input, Some(&format!("{remote}\\{name}"))).await?;
        }
        let downloaded = local.path().join("wildcard results");
        transfer::download(&session, &format!("{remote}\\*.txt"), Some(&downloaded)).await?;
        assert_eq!(std::fs::read(downloaded.join("a's 世界.txt"))?, b"first");
        assert_eq!(std::fs::read(downloaded.join("second.txt"))?, b"second");
        assert!(!downloaded.join("excluded.bin").exists());
        assert!(!execute_line(&session, "exit", &args, &mut log).await?);
        Ok::<_, anyhow::Error>(())
    }.await;
    let _ = session.raw(&format!("& sc.exe delete {} | Out-Null; Remove-Item -LiteralPath {} -Recurse -Force -ErrorAction SilentlyContinue",quote(&service),quote(&remote))).await;
    let closed = session.close().await;
    test?;
    closed
}

#[tokio::test]
#[ignore = "requires a real restricted Windows endpoint selected by WINRM_CONFIGURATION"]
async fn jea_role_policy_and_helper_rejection() -> Result<()> {
    use clap::Parser;
    use evil_winrm_rs::{cli::Cli, shell::execute_line};
    let session = connect().await?;
    let test = async {
        assert!(
            session.jea,
            "select a restricted endpoint with WINRM_CONFIGURATION"
        );
        assert_eq!(
            session
                .execute("Write-Output 'a|b;c'", CancellationToken::new())
                .await?
                .checked()?
                .trim(),
            "a|b;c"
        );
        let text = session
            .execute(
                "Get-Command -Name Get-Date | Select-Object -Property Name",
                CancellationToken::new(),
            )
            .await?
            .checked()?;
        assert!(text.contains("Get-Date"), "{text}");
        assert_eq!(
            session
                .execute(
                    "Write-Output first; Write-Output second",
                    CancellationToken::new()
                )
                .await?
                .checked()?
                .trim(),
            "first\nsecond"
        );
        for command in ["Invoke-Expression -Command '1 + 1'", "Get-Process"] {
            let result = session.execute(command, CancellationToken::new()).await?;
            assert!(
                result.failed || !result.errors.is_empty(),
                "JEA accepted {command}"
            );
        }
        assert!(session.raw("1 + 1").await.is_err());
        let args = Cli::try_parse_from(["test", "-i", "unused", "--no-colors"])?;
        for command in [
            "services",
            "upload unused",
            "download unused",
            "loadps unused",
        ] {
            let error = execute_line(&session, command, &args, &mut None)
                .await
                .expect_err("JEA must reject scripting helpers");
            assert!(error.to_string().contains("unavailable in JEA"));
        }
        assert_eq!(
            session
                .execute("Write-Output recovered", CancellationToken::new())
                .await?
                .checked()?
                .trim(),
            "recovered"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let closed = session.close().await;
    test?;
    closed
}
