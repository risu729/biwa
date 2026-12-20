use crate::Result;
use crate::cli::clean::spawn_background_cleanup;
use crate::cli::hooks::{HookOutput, SyncHook, run_sync_hook};
use crate::cli::transfer::{ResolvedTransfer, TransferArgs, record_connection_use};
use crate::config::types::Config;
use crate::env_vars::parse_cli_env_vars;
use crate::ssh::client::Client;
use crate::{
    ssh::exec::{ExecuteCommandOptions, connect, execute_command_status},
    ssh::sync::{
        LocalSnapshot, Options, ensure_local_snapshot_unchanged,
        ensure_remote_matches_local_snapshot, pull_project, push_project, snapshot_local_project,
    },
};
use color_eyre::eyre::{Context as _, bail};
use std::path::Path;
use tracing::warn;

/// Run commands on remote host.
#[derive(usage_rs::Args, Debug)]
#[usage(effect = "destructive")]
#[expect(
    clippy::struct_excessive_bools,
    reason = "The four independent transfer flags are represented as booleans"
)]
pub(super) struct Run {
    /// Skip automatic synchronization before running the command (automatically selected if --remote-dir is used).
    #[usage(long, conflicts = ["sync", "pull", "pull_always"])]
    skip_sync: bool,

    /// Push project files before running, even when sync.auto is disabled or --remote-dir is set.
    #[usage(long, conflicts = "skip_sync")]
    sync: bool,

    /// Push before running, then mirror the remote project back after a successful command. May overwrite or delete local files.
    #[usage(long, conflicts = ["skip_sync", "pull_always"], verbatim_doc_comment)]
    pull: bool,

    /// Push before running, then mirror the remote project back after any confirmed exit status. May overwrite or delete local files.
    #[usage(long, conflicts = ["skip_sync", "pull"], verbatim_doc_comment)]
    pull_always: bool,

    /// Project transfer options.
    #[usage(flatten)]
    transfer_args: TransferArgs,

    /// Send environment variables to the remote process.
    /// Supports `NAME`, `NAME=value`, wildcard patterns like `NODE_*`, and exclusions like `!*PATH`.
    #[usage(long = "env")]
    env_vars: Vec<String>,

    /// The command to run.
    // `automatic` stops flag interpretation once the command name binds, so
    // everything after it is forwarded to the remote command instead of being
    // captured by biwa's own flags — matching the implicit `biwa <cmd>` form.
    #[usage(double_dash = "automatic")]
    command: String,

    /// The arguments for the command.
    #[usage(double_dash = "automatic")]
    command_args: Vec<String>,
}

/// File-transfer workflow surrounding a remote command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunTransferMode {
    /// Run without transferring project files.
    Skip,
    /// Push before running.
    Push,
    /// Push, run, then pull only after a successful command.
    PullOnSuccess,
    /// Push, run, then pull after any confirmed remote exit status.
    PullAlways,
}

impl RunTransferMode {
    /// Resolves the implicit-command transfer mode from configuration.
    pub(super) const fn from_auto(sync_auto: bool) -> Self {
        if sync_auto { Self::Push } else { Self::Skip }
    }

    /// Returns whether this workflow includes a pre-command push.
    const fn should_push(self) -> bool {
        !matches!(self, Self::Skip)
    }

    /// Returns whether this workflow includes a post-command pull.
    const fn should_pull(self, exit_status: u32) -> bool {
        match self {
            Self::PullOnSuccess => exit_status == 0,
            Self::PullAlways => true,
            Self::Skip | Self::Push => false,
        }
    }

    /// Returns whether this workflow is a round trip.
    const fn is_round_trip(self) -> bool {
        matches!(self, Self::PullOnSuccess | Self::PullAlways)
    }
}

/// Parsed remote command details shared across CLI entrypoints.
pub(super) struct RemoteCommand<'a> {
    /// Command name to execute remotely.
    pub command: &'a str,
    /// Command arguments to pass remotely.
    pub command_args: &'a [String],
    /// CLI `--env` arguments to merge with config env vars.
    pub cli_env_vars: &'a [String],
}

/// Validates configured arguments as `biwa run` options only.
pub(super) fn validate_direct_options(command: &str, options: &[String]) -> Result<()> {
    let argv = ["biwa".to_owned(), "run".to_owned()]
        .into_iter()
        .chain(options.iter().cloned())
        .chain([command.to_owned()]);
    let cli = super::Cli::try_parse_args(argv)
        .wrap_err_with(|| format!("Invalid direct.commands options for `{command}`"))?;

    if cli.verbose != 0 || cli.quiet || cli.silent {
        bail!(
            "`direct.commands.{command}` supports `biwa run` options only; use BIWA_LOG_* environment variables for direct-command output defaults."
        );
    }

    let Some(super::Commands::Run(run)) = cli.command else {
        bail!("`direct.commands.{command}` must contain `biwa run` options only.");
    };
    if run.command != command || !run.command_args.is_empty() {
        bail!(
            "`direct.commands.{command}` must not include the remote command or remote command arguments."
        );
    }

    Ok(())
}

/// Renders a recovery command that preserves both resolved targets and the transfer scope.
fn pull_recovery_command(local_root: &Path, remote_dir: &str, options: &Options) -> Option<String> {
    let local_root = local_root.to_str()?;
    let mut command = vec![
        "biwa pull".to_owned(),
        format!("--sync-root={}", shell_words::quote(local_root)),
        format!("--remote-dir={}", shell_words::quote(remote_dir)),
    ];
    if options.force {
        command.push("--force".to_owned());
    }
    for include in &options.include {
        command.push(format!("--include={}", shell_words::quote(include)));
    }
    for exclude in &options.exclude {
        command.push(format!("--exclude={}", shell_words::quote(exclude)));
    }
    Some(command.join(" "))
}

/// Returns recovery guidance for skipped or failed post-command pulls.
fn pull_recovery_guidance(
    local_root: &Path,
    remote_dir: &str,
    options: &Options,
    pull_failed: bool,
) -> String {
    let retry = if pull_failed {
        "After resolving the pull error, retry the exact resolved transfer scope with"
    } else {
        "To recover the exact resolved transfer scope, run"
    };
    let Some(command) = pull_recovery_command(local_root, remote_dir, options) else {
        return format!(
            "Remote results remain at {remote_dir}. The local root is not valid UTF-8, so an exact recovery command cannot be rendered; rerun `biwa pull` with the original OS-native path and transfer options."
        );
    };
    format!("Remote results remain at {remote_dir}. {retry}: {command}")
}

/// Runs the local sync hooks and the push that precede a remote command.
///
/// Returns the local baseline used by round-trip workflows, if any.
async fn push_phase(
    client: &Client,
    config: &Config,
    transfer: &ResolvedTransfer,
    transfer_mode: RunTransferMode,
    output: HookOutput,
) -> Result<Option<LocalSnapshot>> {
    if !transfer_mode.should_push() {
        return Ok(None);
    }

    // The pre-sync hook runs before the round-trip baseline so files it generates
    // are part of the pushed project instead of looking like concurrent local drift.
    run_sync_hook(
        SyncHook::PreSync,
        &config.hooks,
        &transfer.local_root,
        output,
    )
    .await?;

    let baseline_before_push = if transfer_mode.is_round_trip() {
        Some(snapshot_local_project(&transfer.local_root, config, &transfer.options).await?)
    } else {
        None
    };

    push_project(
        client,
        config,
        &transfer.local_root,
        &transfer.remote_dir,
        &transfer.options,
        output.quiet,
    )
    .await?;

    // The pushed state is verified against the local tree as it was uploaded.
    let pushed = if let Some(before) = baseline_before_push {
        let after = snapshot_local_project(&transfer.local_root, config, &transfer.options).await?;
        ensure_local_snapshot_unchanged(&before, &after, "while the project was being pushed")?;
        ensure_remote_matches_local_snapshot(client, config, &transfer.remote_dir, &after).await?;
        Some(after)
    } else {
        None
    };

    // The post-sync hook runs once the push (and its round-trip verification) is
    // complete, and before the remote command starts.
    if let Err(error) = run_sync_hook(
        SyncHook::PostSync,
        &config.hooks,
        &transfer.local_root,
        output,
    )
    .await
    {
        // The upload already completed, so keep the directory marked as in use.
        record_connection_use(config, &transfer.remote_dir);
        return Err(error);
    }

    // Keep the verified pushed baseline: new paths may come from a concurrent
    // editor save, so accepting them here would let the pull delete unsaved work.
    Ok(pushed)
}

/// Shared execution path for remote commands (used by both `biwa run` and implicit `biwa <args>`).
///
/// Resolves sync root and working directory, optionally syncs, then runs the command
/// in the resolved remote directory.
pub(super) async fn run_remote(
    config: &Config,
    transfer_args: &TransferArgs,
    remote_command: RemoteCommand<'_>,
    transfer_mode: RunTransferMode,
    quiet: bool,
    silent: bool,
) -> Result<()> {
    let transfer = transfer_args.resolve(config)?;
    let client = connect(config, quiet || silent).await?;

    // Mark the directory as in use before remote work starts so background cleanup
    // does not treat an active old project as stale.
    record_connection_use(config, &transfer.remote_dir);

    let baseline = push_phase(
        &client,
        config,
        &transfer,
        transfer_mode,
        HookOutput { quiet, silent },
    )
    .await?;

    let cli_env_vars = parse_cli_env_vars(remote_command.cli_env_vars)?;
    let exit_status = execute_command_status(
        &client,
        config,
        ExecuteCommandOptions {
            command: remote_command.command,
            args: remote_command.command_args,
            cli_env_vars: &cli_env_vars,
            working_dir: Some(&transfer.remote_dir),
            quiet,
            silent,
        },
    )
    .await?;

    if transfer_mode.should_pull(exit_status) {
        pull_project(
			&client,
			config,
			&transfer.local_root,
			&transfer.remote_dir,
			&transfer.options,
			baseline.as_ref(),
			quiet,
		)
		.await
		.wrap_err_with(|| {
			let recovery = pull_recovery_guidance(
				&transfer.local_root,
				&transfer.remote_dir,
				&transfer.options,
				true,
			);
			if exit_status == 0 {
				format!(
					"Remote command succeeded, but pulling results from {} failed. {recovery}",
					transfer.remote_dir,
				)
			} else {
				format!(
					"Remote command exited with code {exit_status}, and pulling results from {} also failed. {recovery}",
					transfer.remote_dir,
				)
			}
		})?;
    }

    record_connection_use(config, &transfer.remote_dir);

    if exit_status != 0 {
        if transfer_mode == RunTransferMode::PullOnSuccess {
            let recovery = pull_recovery_guidance(
                &transfer.local_root,
                &transfer.remote_dir,
                &transfer.options,
                false,
            );
            bail!(
                "Remote command exited with code {exit_status}; results were not pulled. {recovery}"
            );
        }
        bail!("Remote command exited with code {exit_status}");
    }

    // Spawn background cleanup daemon if enabled.
    if config.clean.auto
        && let Err(e) =
            spawn_background_cleanup(config, client.authentication_reusable_noninteractively())
    {
        warn!(error = %e, "Failed to spawn background cleanup");
    }

    Ok(())
}

impl Run {
    /// Resolves the transfer workflow surrounding the remote command.
    const fn transfer_mode(&self, config_sync_auto: bool) -> RunTransferMode {
        if self.pull_always {
            RunTransferMode::PullAlways
        } else if self.pull {
            RunTransferMode::PullOnSuccess
        } else if self.sync {
            RunTransferMode::Push
        } else if self.skip_sync || self.transfer_args.remote_dir.is_some() {
            RunTransferMode::Skip
        } else {
            RunTransferMode::from_auto(config_sync_auto)
        }
    }

    /// Run the execution logic for remote command.
    pub async fn run(self, quiet: bool, silent: bool) -> Result<()> {
        let config = Config::load()?;
        run_remote(
            &config,
            &self.transfer_args,
            RemoteCommand {
                command: &self.command,
                command_args: &self.command_args,
                cli_env_vars: &self.env_vars,
            },
            self.transfer_mode(config.sync.auto),
            quiet,
            silent,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::{RunTransferMode, push_phase};
    use crate::Result;
    use crate::cli::hooks::HookOutput;
    use crate::cli::transfer::ResolvedTransfer;
    use crate::cli::{Cli, Commands};
    use crate::config::types::{Config, HostKeyChecking};
    use crate::ssh::client::auth::Method;
    use crate::ssh::client::{Client, HostKeyVerification};
    use crate::ssh::sync::{Options, ensure_local_snapshot_unchanged, snapshot_local_project};
    use pretty_assertions::{assert_eq, assert_matches};
    use std::path::Path;
    use std::{env, fs};

    #[serial_test::serial]
    #[tokio::test]
    async fn push_phase_keeps_hook_additions_out_of_the_verified_baseline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let local_root = dir.path().join("project");
        fs::create_dir_all(&local_root)?;
        let port = env::var("BIWA_TEST_SSH_PORT")
            .unwrap_or_else(|_| "2222".to_owned())
            .parse()?;
        let client = Client::connect(
            ("127.0.0.1", port),
            "testuser",
            Method::Password("password123".to_owned()),
            HostKeyVerification::new(
                "127.0.0.1".to_owned(),
                port,
                HostKeyChecking::AcceptNew,
                Some(dir.path().join("known_hosts")),
            ),
        )
        .await?;
        let remote = client.execute("mktemp -d").await?;
        assert_eq!(remote.exit_status, 0);
        let transfer = ResolvedTransfer {
            local_root,
            remote_dir: remote.stdout.trim().to_owned(),
            options: Options::default(),
        };
        let mut config = Config {
            state_dir: Some(dir.path().join("state")),
            ..Config::default()
        };
        config.sync.sftp.cache.enabled = false;
        config.hooks.pre_sync = Some("sh -c 'printf generated > generated.txt'".to_owned());
        config.hooks.post_sync = Some("sh -c 'printf edited > editor.txt'".to_owned());
        let output = HookOutput {
            quiet: true,
            silent: true,
        };
        let result: Result<()> = async {
            let baseline = push_phase(
                &client,
                &config,
                &transfer,
                RunTransferMode::PullOnSuccess,
                output,
            )
            .await?
            .expect("round trip captures a baseline");
            let after =
                snapshot_local_project(&transfer.local_root, &config, &transfer.options).await?;
            let error =
                ensure_local_snapshot_unchanged(&baseline, &after, "during post-sync").unwrap_err();
            assert!(error.to_string().contains("editor.txt"));
            assert_eq!(
                fs::read_to_string(transfer.local_root.join("editor.txt"))?,
                "edited"
            );
            fs::remove_file(transfer.local_root.join("generated.txt"))?;
            fs::remove_file(transfer.local_root.join("editor.txt"))?;
            assert!(
                push_phase(&client, &config, &transfer, RunTransferMode::Skip, output)
                    .await?
                    .is_none()
            );
            assert!(!transfer.local_root.join("generated.txt").exists());
            assert!(!transfer.local_root.join("editor.txt").exists());
            config.hooks.post_sync = Some("sh -c 'exit 3'".to_owned());
            let error = push_phase(&client, &config, &transfer, RunTransferMode::Push, output)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("exited with code 3"));
            Ok(())
        }
        .await;
        let cleanup = client
            .execute(&format!(
                "rm -rf -- {}",
                shell_words::quote(&transfer.remote_dir)
            ))
            .await?;
        assert_eq!(cleanup.exit_status, 0);
        result
    }

    #[test]
    fn run_command() {
        let args = Cli::parse_unchecked(["biwa", "run", "ls", "-la"]);
        assert_eq!(args.run_command_args, Vec::<String>::new());
        if let Some(Commands::Run(run)) = args.command {
            assert_eq!(run.command, "ls");
            assert_eq!(run.command_args, vec!["-la"]);
            assert_eq!(run.env_vars, Vec::<String>::new());
        } else {
            assert_matches!(args.command, Some(Commands::Run(_)));
        }
    }

    #[test]
    fn run_command_alias() {
        let args = Cli::parse_unchecked(["biwa", "r", "pwd"]);
        if let Some(Commands::Run(run)) = args.command {
            assert_eq!(run.command, "pwd");
            assert_eq!(run.command_args, Vec::<String>::new());
            assert_eq!(run.env_vars, Vec::<String>::new());
        } else {
            assert_matches!(args.command, Some(Commands::Run(_)));
        }
    }

    #[test]
    fn run_supports_env_flag_forms() {
        let args = Cli::parse_unchecked([
            "biwa", "run", "--env", "NODE_ENV", "--env", "DEBUG=1", "printenv",
        ]);
        if let Some(Commands::Run(run)) = args.command {
            assert_eq!(
                run.env_vars,
                vec!["NODE_ENV".to_owned(), "DEBUG=1".to_owned()]
            );
        } else {
            assert_matches!(args.command, Some(Commands::Run(_)));
        }
    }

    #[test]
    fn transfer_mode() {
        #[expect(
            clippy::unreachable,
            reason = "unreachable is acceptable in test helpers"
        )]
        let parse_run = |args: &[&str]| -> super::Run {
            let cli = Cli::parse_unchecked(args.iter().copied());
            let Commands::Run(run) = cli.command.unwrap() else {
                unreachable!();
            };
            run
        };

        assert_eq!(
            parse_run(&["biwa", "run", "ls"]).transfer_mode(true),
            super::RunTransferMode::Push
        );
        assert_eq!(
            parse_run(&["biwa", "run", "ls"]).transfer_mode(false),
            super::RunTransferMode::Skip
        );
        assert_eq!(
            parse_run(&["biwa", "run", "--skip-sync", "ls"]).transfer_mode(true),
            super::RunTransferMode::Skip
        );
        assert_eq!(
            parse_run(&["biwa", "run", "--sync", "ls"]).transfer_mode(false),
            super::RunTransferMode::Push
        );
        assert_eq!(
            parse_run(&["biwa", "run", "-d", "/tmp", "ls"]).transfer_mode(true),
            super::RunTransferMode::Skip
        );
        assert_eq!(
            parse_run(&["biwa", "run", "-d", "/tmp", "--sync", "ls"]).transfer_mode(false),
            super::RunTransferMode::Push
        );
        assert_eq!(
            parse_run(&["biwa", "run", "--pull", "ls"]).transfer_mode(false),
            super::RunTransferMode::PullOnSuccess
        );
        assert_eq!(
            parse_run(&["biwa", "run", "-d", "/tmp", "--pull-always", "ls"]).transfer_mode(false),
            super::RunTransferMode::PullAlways
        );
    }

    #[test]
    fn pull_modes_conflict_with_skip_sync() {
        for flags in [
            ["--skip-sync", "--pull"],
            ["--pull", "--skip-sync"],
            ["--skip-sync", "--pull-always"],
            ["--pull-always", "--skip-sync"],
        ] {
            let _conflict_error =
                Cli::try_parse_args(["biwa", "run", flags[0], flags[1], "true"]).unwrap_err();
        }
    }

    #[test]
    fn transfer_flag_conflicts_and_redundancy() {
        for flags in [
            ["--skip-sync", "--sync"],
            ["--sync", "--skip-sync"],
            ["--pull", "--pull-always"],
            ["--pull-always", "--pull"],
        ] {
            let _conflict_error =
                Cli::try_parse_args(["biwa", "run", flags[0], flags[1], "true"]).unwrap_err();
        }

        let run = parse_run_command(&["biwa", "run", "--sync", "--pull", "true"]);
        assert_eq!(
            run.transfer_mode(false),
            super::RunTransferMode::PullOnSuccess
        );
    }

    #[test]
    fn should_pull_matches_exit_policy() {
        use super::RunTransferMode::{PullAlways, PullOnSuccess, Push, Skip};

        assert!(!Skip.should_pull(0));
        assert!(!Push.should_pull(0));
        assert!(PullOnSuccess.should_pull(0));
        assert!(!PullOnSuccess.should_pull(7));
        assert!(PullAlways.should_pull(0));
        assert!(PullAlways.should_pull(7));
    }

    #[test]
    fn recovery_command_round_trips_adversarial_option_values() {
        let options = Options {
            force: true,
            include: vec!["/tmp/project/a b/**".to_owned()],
            exclude: vec!["-excluded/**".to_owned()],
        };
        let command =
            super::pull_recovery_command(Path::new("/tmp/project a"), "-remote", &options).unwrap();
        let arguments = shell_words::split(&command).unwrap();

        assert_eq!(
            arguments,
            vec![
                "biwa",
                "pull",
                "--sync-root=/tmp/project a",
                "--remote-dir=-remote",
                "--force",
                "--include=/tmp/project/a b/**",
                "--exclude=-excluded/**",
            ]
        );
        let parsed = Cli::try_parse_args(arguments).unwrap();
        assert_matches!(parsed.command, Some(Commands::Pull(_)));
    }

    #[cfg(unix)]
    #[test]
    fn recovery_guidance_does_not_claim_exactness_for_non_utf8_roots() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let root = Path::new(OsStr::from_bytes(b"/tmp/project-\xff"));
        let guidance = super::pull_recovery_guidance(root, "remote", &Options::default(), false);

        assert!(guidance.contains("not valid UTF-8"), "guidance: {guidance}");
        assert!(
            guidance.contains("cannot be rendered"),
            "guidance: {guidance}"
        );
    }

    #[test]
    fn pull_after_separator_is_forwarded_to_remote_command() {
        let run = parse_run_command(&["biwa", "run", "--", "echo", "--pull"]);
        assert!(!run.pull);
        assert_eq!(run.command_args, vec!["--pull"]);
    }

    #[test]
    fn unknown_flag_before_command_is_rejected() {
        // A mistyped flag must error instead of silently becoming the remote
        // command name.
        let _unknown_flag_error =
            Cli::try_parse_args(["biwa", "run", "--pul", "true"]).unwrap_err();
        let _root_unknown_flag_error = Cli::try_parse_args(["biwa", "--typo", "ls"]).unwrap_err();
    }

    #[test]
    fn flags_after_command_are_forwarded_verbatim() {
        // Once the command name binds, biwa's own flags no longer apply:
        // everything after it belongs to the remote command.
        let run = parse_run_command(&["biwa", "run", "grep", "-e", "pattern", "file"]);
        assert_eq!(run.command, "grep");
        assert_eq!(run.command_args, vec!["-e", "pattern", "file"]);
        assert_eq!(run.transfer_args.exclude, Vec::<String>::new());

        let run = parse_run_command(&["biwa", "run", "sh", "--pull", "-c", "script"]);
        assert!(!run.pull);
        assert_eq!(run.command_args, vec!["--pull", "-c", "script"]);
    }

    #[test]
    fn first_separator_is_consumed_and_second_is_forwarded() {
        // usage semantics: the first `--` is always a separator, even after the
        // trailing capture started; only a second `--` reaches the remote command.
        let run = parse_run_command(&["biwa", "run", "sh", "-c", "script", "--", "path"]);
        assert_eq!(run.command_args, vec!["-c", "script", "path"]);

        let run = parse_run_command(&["biwa", "run", "sh", "-c", "script", "--", "--", "path"]);
        assert_eq!(run.command_args, vec!["-c", "script", "--", "path"]);
    }

    #[expect(
        clippy::unreachable,
        reason = "unreachable is acceptable in test helpers"
    )]
    fn parse_run_command(args: &[&str]) -> super::Run {
        let cli = Cli::parse_unchecked(args.iter().copied());
        let Commands::Run(run) = cli.command.unwrap() else {
            unreachable!();
        };
        run
    }
}
