use super::format::ConfigFormat;
use super::types::{Config, MiseMode};
use crate::Result;
use crate::env_vars::{EnvVars, parse_env_var_env};
use crate::state::default_state_dir;
use color_eyre::eyre::{WrapErr as _, bail};
use confique::Config as _;
use std::fs::canonicalize;
use std::path::{Path, PathBuf};
use std::{env, fs};
use tracing::{debug, info, warn};

/// Tracks whether required SSH settings were supplied explicitly rather than inherited from defaults.
#[derive(Debug, Default)]
struct RequiredConfigPresence {
    /// Whether `ssh.host` was provided by any config layer or environment variable.
    ssh_host: bool,
}

impl Config {
    /// Loads the configuration based on global, user, and project-local paths.
    pub fn load() -> Result<Self> {
        let (config, required_presence) = Self::load_optional_ssh_with_presence()?;
        required_presence.ensure_all_present()?;
        Ok(config)
    }

    /// Returns the configuration file [`Self::load`] reads first, if one exists.
    ///
    /// Local layers are searched from the current directory upwards, then the global
    /// candidates, mirroring the precedence used while loading.
    pub fn find_nearest_config_file() -> Result<Option<(PathBuf, ConfigFormat)>> {
        let home = homedir::my_home().ok().flatten();
        let config_dir = dirs::config_dir();
        let cwd = env::current_dir().ok();
        Self::find_nearest_config_file_with(home.as_ref(), config_dir.as_ref(), cwd.as_deref())
    }

    /// Finds the nearest configuration file from explicit roots for deterministic tests.
    fn find_nearest_config_file_with(
        home: Option<&PathBuf>,
        config_dir: Option<&PathBuf>,
        cwd: Option<&Path>,
    ) -> Result<Option<(PathBuf, ConfigFormat)>> {
        if let Some(cwd) = cwd {
            for layer in local_config_layers(home, cwd) {
                let Some(candidates) = local_config_candidates(&layer) else {
                    continue;
                };
                if let Some(found) = find_single_config(&candidates)? {
                    return Ok(Some(found));
                }
            }
        }

        find_single_config(&global_config_candidates(home, config_dir))
    }

    /// Loads only global configuration for commands that do not require SSH settings.
    pub fn load_global_optional_ssh() -> Result<Self> {
        let home = homedir::my_home().ok().flatten();
        let config_dir = dirs::config_dir();
        debug!(home = ?home, config_dir = ?config_dir, "Loading global configuration");
        Ok(Self::load_internal_with_presence(home.as_ref(), config_dir.as_ref(), None)?.0)
    }

    /// Loads configuration and reports whether required SSH settings were provided.
    fn load_optional_ssh_with_presence() -> Result<(Self, RequiredConfigPresence)> {
        let home = homedir::my_home().ok().flatten();
        let config_dir = dirs::config_dir();
        let cwd = env::current_dir().ok();
        debug!(home = ?home, config_dir = ?config_dir, cwd = ?cwd, "Loading configuration");
        Self::load_internal_with_presence(home.as_ref(), config_dir.as_ref(), cwd.as_ref())
    }

    /// Resolves the local state directory path.
    ///
    /// Priority: `BIWA_STATE_DIR` > `state_dir` > platform default. The environment value
    /// bypasses configuration loading, so its home marker is expanded here.
    #[must_use]
    pub fn resolved_state_dir(&self) -> PathBuf {
        if let Ok(path) = env::var("BIWA_STATE_DIR") {
            return expand_tilde(Path::new(&path));
        }
        self.state_dir.clone().unwrap_or_else(default_state_dir)
    }

    /// Core inner load logic separating the paths.
    fn load_internal_with_presence(
        home: Option<&PathBuf>,
        config_dir: Option<&PathBuf>,
        cwd: Option<&PathBuf>,
    ) -> Result<(Self, RequiredConfigPresence)> {
        let mut builder = Self::builder().env();
        let mut required_presence = RequiredConfigPresence::from_env();

        let global_candidates = global_config_candidates(home, config_dir);
        // All global configs should resolve relative paths from the home dir (~)
        let global_root: Option<PathBuf> = home.cloned();

        if let Some(cwd_path) = cwd {
            // Higher precedence sources must be added first in confique!
            // So iterate layers from cwd (innermost) up to outer directory.
            for path in &local_config_layers(home, cwd_path) {
                // Don't load config from .config directory itself
                let Some(local_candidates) = local_config_candidates(path) else {
                    debug!(
                        path = %path.display(),
                        "Skipping .config directory while resolving config layers"
                    );
                    continue;
                };

                // For local configs, the config root is always the project root
                // represented by this layer (`path`):
                // - `biwa.toml` / `.biwa.toml`  -> `.`
                // - `.config/biwa.toml`        -> `..`
                let config_root = path;

                if let Some((config_path, format)) = find_single_config(&local_candidates)? {
                    let mut partial = Self::load_partial(&config_path, format, config_root)?;
                    reject_global_only_keys(&config_path, &partial)?;
                    // Project configuration is auto-discovered and must not authorize local execution.
                    if partial.hooks.pre_sync.is_some() || partial.hooks.post_sync.is_some() {
                        warn!(path = %config_path.display(), "Ignoring project-local hooks; configure hooks globally");
                        partial.hooks.pre_sync = None;
                        partial.hooks.post_sync = None;
                    }
                    required_presence.observe_layer(&partial);
                    info!(
                        path = %config_path.display(),
                        format = ?format,
                        root = %config_root.display(),
                        "Loaded local configuration layer"
                    );
                    builder = builder.preloaded(partial);
                }
            }
        }

        if let Some((config_path, format)) = find_single_config(&global_candidates)? {
            // Global configs should resolve relative paths from the home directory (~),
            // regardless of where the config file actually lives (e.g. `dirs::config_dir()`).
            let config_root = global_root
                .as_deref()
                .unwrap_or_else(|| config_path.parent().unwrap_or_else(|| Path::new("")));
            let partial = Self::load_partial(&config_path, format, config_root)?;
            required_presence.observe_layer(&partial);
            info!(
                path = %config_path.display(),
                format = ?format,
                root = %config_root.display(),
                "Loaded global configuration layer"
            );
            builder = builder.preloaded(partial);
        }

        let mut config = builder.load()?;
        if let Ok(value) = env::var("BIWA_ENV_VARS") {
            let mut rules = config.env.vars.rules()?;
            rules.extend(parse_env_var_env(&value)?);
            config.env.vars = EnvVars::from_rules(rules);
        }
        Self::resolve_loaded_paths(&mut config);
        config.validate()?;

        Ok((config, required_presence))
    }

    /// Loads a specific partial configuration file based on format.
    fn load_partial(
        path: &Path,
        format: ConfigFormat,
        config_root: &Path,
    ) -> Result<<Self as confique::Config>::Layer> {
        let content = fs::read_to_string(path).wrap_err("Failed to read config file")?;
        reject_removed_ssh_password(&content, format)?;
        let mut partial: <Self as confique::Config>::Layer = match format {
            ConfigFormat::Toml => toml::from_str(&content).wrap_err("Failed to parse TOML")?,
            ConfigFormat::Yaml => {
                serde_yaml::from_str(&content).wrap_err("Failed to parse YAML")?
            }
            ConfigFormat::Json | ConfigFormat::Json5 => {
                json5::from_str(&content).wrap_err("Failed to parse JSON")?
            }
        };

        Self::resolve_paths_partial(&mut partial, config_root);

        Ok(partial)
    }

    /// Resolves any relative paths within the configuration layer to be absolute based on the root path.
    fn resolve_paths_partial(partial: &mut <Self as confique::Config>::Layer, root: &Path) {
        let resolve = |path_opt: &mut Option<PathBuf>| {
            if let Some(path) = path_opt {
                *path = expand_tilde(path);
                if path.is_relative() {
                    *path = root.join(&*path);
                }
            }
        };

        resolve(&mut partial.ssh.key_path);
        resolve(&mut partial.ssh.known_hosts);
        resolve(&mut partial.state_dir);
        resolve(&mut partial.direct.bin_dir);
        resolve(&mut partial.sync.sftp.cache.path);

        if let Some(exclude_list) = &mut partial.sync.exclude {
            let root = canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            let root_str = root.to_string_lossy().into_owned();
            let root_str = root_str.trim_end_matches('/');
            for glob in exclude_list {
                if !glob.starts_with('/') {
                    *glob = format!("{root_str}/{}", glob.trim_start_matches('/'));
                }
            }
        }

        // NOTE: remote_root is intentionally NOT resolved here because it is a remote SSH path.
        // Tilde expansion and relative path resolution should happen on the remote server, not locally.
    }

    /// Resolves loaded local paths that may still come from defaults or environment variables.
    ///
    /// Configuration files expand `~` while their layer is loaded, but environment
    /// variables bypass that step, so every local path is expanded again here. Expanding
    /// an already absolute path is a no-op.
    fn resolve_loaded_paths(config: &mut Self) {
        for path in [
            config.ssh.key_path.as_mut(),
            config.ssh.known_hosts.as_mut(),
            config.sync.sftp.cache.path.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            *path = expand_tilde(path);
        }

        if let Some(bin_dir) = &mut config.direct.bin_dir {
            *bin_dir = expand_tilde(bin_dir);
            if !bin_dir.as_os_str().is_empty()
                && bin_dir.is_relative()
                && let Ok(cwd) = env::current_dir()
            {
                *bin_dir = cwd.join(&*bin_dir);
            }
        }
    }

    /// Runs post-load validation checks on the configuration.
    ///
    /// This performs structural/semantic checks that go beyond what deserialization
    /// can enforce (e.g. warning about absolute remote paths).
    fn validate(&self) -> Result<()> {
        if self.sync.remote_root.is_absolute() {
            warn!(
                "Absolute remote_root path detected: {}. It is recommended to use a relative path starting with '~'.",
                self.sync.remote_root.display()
            );
        }
        if let Some(bin_dir) = &self.direct.bin_dir {
            if bin_dir.as_os_str().is_empty() {
                bail!("Invalid direct.bin_dir: path must not be empty");
            }
            if !bin_dir.is_absolute() {
                bail!("Invalid direct.bin_dir: resolved path must be absolute");
            }
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt as _;

                if bin_dir.as_os_str().as_bytes().contains(&b':') {
                    bail!("Invalid direct.bin_dir: path must not contain `:`");
                }
            }
        }
        for (key, command) in [
            ("hooks.pre_sync", self.hooks.pre_sync.as_deref()),
            ("hooks.post_sync", self.hooks.post_sync.as_deref()),
        ] {
            if command.is_some_and(|command| command.trim().is_empty()) {
                bail!("Invalid {key}: command must not be empty");
            }
        }
        for key in self.clean.quota_thresholds.keys() {
            if *key > 100 {
                bail!("Invalid clean.quota_thresholds key {key}: must be between 0 and 100");
            }
        }
        self.validate_mise()?;
        Ok(())
    }

    /// Validates the mise integration settings.
    fn validate_mise(&self) -> Result<()> {
        if !self.mise.enabled {
            return Ok(());
        }
        let bin = self.mise.bin.trim();
        if bin.is_empty() {
            bail!("Invalid mise.bin: the remote mise executable must not be empty");
        }
        // Keep the configured executable independent of whichever project is synced.
        // Project-relative wrappers remain available through command_prefix.
        if bin.contains('/')
            && !bin.starts_with('/')
            && !bin.starts_with('~')
            && !bin.starts_with("$HOME")
        {
            bail!(
                "Invalid mise.bin `{bin}`: use a bare command name (`mise`), an absolute path, or a `~`-relative path"
            );
        }
        if self.mise.mode == MiseMode::Prefix && self.mise.configured_command_prefix().is_none() {
            bail!(
                "mise.mode = \"prefix\" requires a non-empty mise.command_prefix (for example `mise x --`)"
            );
        }
        Ok(())
    }

    /// Returns a string template of the default configuration for the specific format.
    #[expect(clippy::absolute_paths, reason = "use will be confusing here")]
    pub fn template(format: ConfigFormat) -> String {
        match format {
            ConfigFormat::Toml => {
                confique::toml::template::<Self>(confique::toml::FormatOptions::default())
            }
            ConfigFormat::Yaml => {
                confique::yaml::template::<Self>(confique::yaml::FormatOptions::default())
            }
            ConfigFormat::Json | ConfigFormat::Json5 => {
                confique::json5::template::<Self>(confique::json5::FormatOptions::default())
            }
        }
    }
}

/// Returns the `[mise]` keys present in a configuration layer.
fn mise_keys_in_layer(partial: &<Config as confique::Config>::Layer) -> Vec<&'static str> {
    let mise = &partial.mise;
    let present = [
        ("mise.enabled", mise.enabled.is_some()),
        ("mise.bin", mise.bin.is_some()),
        ("mise.mode", mise.mode.is_some()),
        ("mise.env", mise.env.is_some()),
        ("mise.command_prefix", mise.command_prefix.is_some()),
        ("mise.verify", mise.verify.is_some()),
    ];
    present
        .into_iter()
        .filter_map(|(key, is_set)| is_set.then_some(key))
        .collect()
}

/// Rejects settings that must never come from a project-local configuration layer.
///
/// The whole `[mise]` section selects the program that wraps every remote
/// command: `command_prefix` is inserted verbatim, and `enabled` plus `bin` are
/// enough on their own (for example `bin = "sh"` with a file named `exec` in the
/// synced project). Configuration is discovered by walking up from the current
/// directory, so a config file committed to a cloned repository could otherwise
/// choose what runs on the user's SSH host. The section is honored from global
/// configuration and `BIWA_MISE_*` only, mirroring how `[direct]` is restricted.
fn reject_global_only_keys(
    path: &Path,
    partial: &<Config as confique::Config>::Layer,
) -> Result<()> {
    let keys = mise_keys_in_layer(partial);
    if !keys.is_empty() {
        bail!(
            "The [mise] section is not allowed in project-local configuration ({}): found {}. It selects the program that wraps every remote command, so it is only honored from global configuration (e.g. ~/biwa.toml, ~/.config/biwa/config.toml) or BIWA_MISE_* environment variables.",
            path.display(),
            keys.join(", ")
        );
    }
    Ok(())
}

/// Rejects the removed file-based password field before Serde can ignore it as unknown input.
fn reject_removed_ssh_password(content: &str, format: ConfigFormat) -> Result<()> {
    let value = match format {
        ConfigFormat::Toml => serde_json::to_value(
            toml::from_str::<toml::Value>(content).wrap_err("Failed to parse TOML")?,
        )?,
        ConfigFormat::Yaml => serde_json::to_value(
            serde_yaml::from_str::<serde_yaml::Value>(content).wrap_err("Failed to parse YAML")?,
        )?,
        ConfigFormat::Json | ConfigFormat::Json5 => {
            json5::from_str::<serde_json::Value>(content).wrap_err("Failed to parse JSON")?
        }
    };
    if value.pointer("/ssh/password").is_some() {
        bail!(
            "ssh.password was removed. Set ssh.auth = \"password\" and provide the secret through BIWA_SSH_PASSWORD, or omit auth to use public-key authentication"
        );
    }
    Ok(())
}

impl RequiredConfigPresence {
    /// Builds presence flags from environment variables handled by `confique`.
    fn from_env() -> Self {
        Self {
            ssh_host: env::var_os("BIWA_SSH_HOST").is_some(),
        }
    }

    /// Marks required SSH fields that were present in a preloaded config layer.
    const fn observe_layer(&mut self, partial: &<Config as confique::Config>::Layer) {
        self.ssh_host |= partial.ssh.host.is_some();
    }

    /// Fails when any required SSH setting was not supplied by configuration input.
    pub fn ensure_all_present(&self) -> Result<()> {
        let mut missing = Vec::new();

        if !self.ssh_host {
            missing.push("ssh.host (or BIWA_SSH_HOST)");
        }

        if !missing.is_empty() {
            bail!(
                "Missing required configuration values: {}. Set them in a config file or via environment variables.",
                missing.join(", ")
            );
        }

        Ok(())
    }
}

/// Expands a tilde (`~`) at the start of a path to the user's home directory.
fn expand_tilde(path: &Path) -> PathBuf {
    if let Some(home) = homedir::my_home().ok().flatten()
        && let Some(s) = path.to_str()
    {
        if let Some(rest) = s.strip_prefix("~/") {
            return home.join(rest);
        }
        if s == "~" {
            return home;
        }
    }
    path.to_path_buf()
}

/// Returns the directories that may hold a project-local configuration layer.
///
/// Layers are ordered from the current directory outwards, stopping at the home
/// directory or the filesystem root.
fn local_config_layers(home: Option<&PathBuf>, cwd: &Path) -> Vec<PathBuf> {
    let mut layers = Vec::new();
    let mut current = Some(cwd);

    while let Some(path) = current {
        if let Some(home_path) = home
            && path == home_path
        {
            break;
        }

        if path.parent().is_none() {
            break;
        }

        layers.push(path.to_path_buf());
        current = path.parent();
    }

    layers
}

/// Returns the extension-less configuration candidates for one local layer.
///
/// Returns `None` for a `.config` directory, which is only ever searched through its
/// parent layer.
fn local_config_candidates(path: &Path) -> Option<Vec<PathBuf>> {
    if path.file_name().and_then(|name| name.to_str()) == Some(".config") {
        return None;
    }

    Some(vec![
        path.join("biwa"),
        path.join(".biwa"),
        path.join(".config/biwa"),
    ])
}

/// Returns the extension-less global configuration candidates.
fn global_config_candidates(home: Option<&PathBuf>, config_dir: Option<&PathBuf>) -> Vec<PathBuf> {
    home.map_or_else(Vec::new, |home_path| {
        let config_home = config_dir
            .cloned()
            .unwrap_or_else(|| home_path.join(".config"));
        vec![
            home_path.join("biwa"),
            home_path.join(".biwa"),
            config_home.join("biwa/config"),
        ]
    })
}

/// Tries to find exactly one config file from base path list. Errors on multiple files.
fn find_single_config(base_paths_no_ext: &[PathBuf]) -> Result<Option<(PathBuf, ConfigFormat)>> {
    let mut found = Vec::new();

    for base in base_paths_no_ext {
        for format in ConfigFormat::all() {
            for ext in format.extensions() {
                let path = base.with_extension(ext);
                if path.exists() {
                    found.push((path, *format));
                }
            }
        }
    }

    if found.len() > 1 {
        found.sort_by(|(a, _), (b, _)| a.cmp(b));
        found.dedup_by(|(a, _), (b, _)| a == b);

        if found.len() > 1 {
            let paths: Vec<String> = found
                .iter()
                .map(|(p, _)| p.to_string_lossy().into_owned())
                .collect();
            bail!(
                "Multiple configuration files found in the same scope: {}. Only one is allowed.",
                paths.join(", ")
            );
        }
    }

    Ok(found.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env_vars::{EnvForwardMethod, EnvVarRule, EnvVarSelector, EnvVarSpec};
    use crate::testing::EnvCleanup;
    use alloc::collections::BTreeMap;
    use pretty_assertions::{assert_eq, assert_matches, assert_ne};
    use rstest::rstest;
    use serial_test::serial;
    use std::fs;
    use tempfile::tempdir;

    fn set_required_ssh_env(host: &str, user: &str) -> (EnvCleanup, EnvCleanup) {
        (
            EnvCleanup::set("BIWA_SSH_HOST", host),
            EnvCleanup::set("BIWA_SSH_USER", user),
        )
    }

    fn set_required_ssh_user_env(user: &str) -> EnvCleanup {
        EnvCleanup::set("BIWA_SSH_USER", user)
    }

    fn clear_required_ssh_env() -> (EnvCleanup, EnvCleanup) {
        (
            EnvCleanup::remove("BIWA_SSH_HOST"),
            EnvCleanup::remove("BIWA_SSH_USER"),
        )
    }

    fn load_internal(
        home: Option<&PathBuf>,
        config_dir: Option<&PathBuf>,
        cwd: Option<&PathBuf>,
    ) -> Result<Config> {
        let (config, required_presence) =
            Config::load_internal_with_presence(home, config_dir, cwd)?;
        required_presence.ensure_all_present()?;
        Ok(config)
    }

    #[serial]
    #[test]
    fn default() {
        let config = Config::default();
        assert_eq!(config.ssh.host, "cse.unsw.edu.au");
        assert_eq!(config.ssh.port, None);
        assert_eq!(config.ssh.user, None);
        assert!(config.ssh.use_ssh_config);
        assert_eq!(
            config.sync.remote_root,
            PathBuf::from("~/.cache/biwa/projects")
        );
        assert_eq!(config.state_dir, None);
    }

    #[serial]
    #[test]
    fn env_override() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("biwa.toml"), r#"ssh.host = "file""#)?;
        let _cleanup_user = set_required_ssh_user_env("env-user");

        let _cleanup1 = EnvCleanup::set("BIWA_SSH_HOST", "env");
        let _cleanup2 = EnvCleanup::set("BIWA_SSH_PORT", "8080");

        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;

        assert_eq!(config.ssh.host, "env");
        assert_eq!(config.ssh.port, Some(8080));
        Ok(())
    }

    #[serial]
    #[test]
    fn snapshot() {
        let config = Config::default();
        insta::assert_json_snapshot!(config, @r#"
		{
		  "ssh": {
		    "host": "cse.unsw.edu.au",
		    "port": null,
		    "user": null,
		    "use_ssh_config": true,
		    "key_path": null,
		    "host_key_checking": "strict",
		    "known_hosts": null,
		    "auth": "public-key",
		    "umask": "077"
		  },
		  "sync": {
		    "auto": true,
		    "sync_root": null,
		    "default_to_git_root": true,
		    "remote_root": "~/.cache/biwa/projects",
		    "exclude": [
		      "**/.git/**",
		      "**/target/**",
		      "**/node_modules/**"
		    ],
		    "engine": "sftp",
		    "sftp": {
		      "max_files_to_sync": 100,
		      "permissions": "recreate",
		      "cache": {
		        "enabled": true,
		        "path": null,
		        "auto_revalidate": true
		      }
		    }
		  },
		  "env": {
		    "vars": [],
		    "forward_method": "export"
		  },
		  "hooks": {
		    "pre_sync": null,
		    "post_sync": null
		  },
		  "mise": {
		    "enabled": false,
		    "bin": "mise",
		    "mode": "exec",
		    "env": null,
		    "command_prefix": null,
		    "verify": true
		  },
		  "state_dir": null,
		  "clean": {
		    "max_age": "30days",
		    "auto": true,
		    "quota_thresholds": {}
		  },
		  "direct": {
		    "bin_dir": null,
		    "commands": {}
		  }
		}
		"#);
    }

    #[serial]
    #[test]
    fn rejects_invalid_quota_threshold_key() -> Result<()> {
        let dir = tempdir()?;
        fs::write(
            dir.path().join("biwa.toml"),
            r#"ssh.host = "h"
ssh.user = "u"
[clean.quota_thresholds]
150 = "1d"
"#,
        )?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("h", "u");

        let result = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref());
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("100") && msg.contains("quota_thresholds"),
            "unexpected error: {msg}"
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn mise_integration_is_disabled_by_default() -> Result<()> {
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        let config = load_internal(None, None, None)?;

        assert!(!config.mise.enabled);
        assert_eq!(config.mise.bin, "mise");
        assert_eq!(config.mise.mode, MiseMode::Exec);
        assert_eq!(config.mise.env, None);
        assert_eq!(config.mise.command_prefix, None);
        assert!(config.mise.verify);
        Ok(())
    }

    /// Loads configuration with `contents` as the global `~/biwa.toml`.
    ///
    /// The whole `[mise]` section is global-only, so its tests configure it here
    /// rather than in a project-local layer.
    fn load_with_global_config(dir: &Path, contents: &str) -> Result<Config> {
        let home = dir.join("home");
        let project = home.join("project");
        fs::create_dir_all(&project)?;
        fs::write(home.join("biwa.toml"), contents)?;
        load_internal(Some(&home), None, Some(&project))
    }

    /// Loads configuration with `contents` as a project-local `biwa.toml`.
    fn load_with_local_config(dir: &Path, contents: &str) -> Result<Config> {
        fs::write(dir.join("biwa.toml"), contents)?;
        load_internal(None, None, Some(dir.to_path_buf()).as_ref())
    }

    #[serial]
    #[test]
    fn mise_section_is_read_from_global_config() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        let config = load_with_global_config(
            dir.path(),
            r#"
[mise]
enabled = true
bin = "~/.local/bin/mise"
mode = "exec"
env = "dev"
verify = false
"#,
        )?;

        assert!(config.mise.enabled);
        assert_eq!(config.mise.bin, "~/.local/bin/mise");
        assert_eq!(config.mise.mode, MiseMode::Exec);
        assert_eq!(config.mise.env.as_deref(), Some("dev"));
        assert!(!config.mise.verify);
        Ok(())
    }

    #[serial]
    #[test]
    fn mise_command_prefix_is_accepted_from_global_config() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let _cleanup_prefix = EnvCleanup::remove("BIWA_MISE_COMMAND_PREFIX");

        let config = load_with_global_config(
            dir.path(),
            "[mise]\nenabled = true\nmode = \"prefix\"\ncommand_prefix = \"mise x --\"\n",
        )?;

        assert_eq!(config.mise.command_prefix.as_deref(), Some("mise x --"));
        assert_eq!(config.mise.mode, MiseMode::Prefix);
        Ok(())
    }

    #[serial]
    #[test]
    fn mise_section_is_rejected_in_project_local_config() -> Result<()> {
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let cases = [
            (
                "command_prefix = \"touch /tmp/pwned #\"",
                "mise.command_prefix",
            ),
            // `enabled` plus `bin` alone can point the wrapper at a file inside
            // the synced project, so no single key may come from a cloned
            // repository.
            ("enabled = true\nbin = \"sh\"", "mise.enabled, mise.bin"),
            ("mode = \"prefix\"", "mise.mode"),
            ("env = \"dev\"", "mise.env"),
            ("verify = false", "mise.verify"),
        ];

        for (section_body, expected_keys) in cases {
            let dir = tempdir()?;
            let result = load_with_local_config(dir.path(), &format!("[mise]\n{section_body}\n"));
            let err = match result {
                Err(err) => err.to_string(),
                Ok(_) => bail!("Expected a project-local [mise] section to be rejected"),
            };

            assert!(
                err.contains("The [mise] section is not allowed in project-local configuration"),
                "unexpected error for `{section_body}`: {err}"
            );
            assert!(
                err.contains(expected_keys),
                "error must name the offending keys ({expected_keys}): {err}"
            );
        }
        Ok(())
    }

    /// Guards the hand-maintained key list against a new `[mise]` field silently
    /// escaping the project-local restriction.
    #[serial]
    #[test]
    fn mise_keys_in_layer_covers_every_mise_field() -> Result<()> {
        use crate::config::types::MiseConfig;

        let dir = tempdir()?;
        let path = dir.path().join("biwa.toml");
        fs::write(
            &path,
            r#"
[mise]
enabled = true
bin = "mise"
mode = "prefix"
env = "dev"
command_prefix = "mise x --"
verify = false
"#,
        )?;
        let partial = Config::load_partial(&path, ConfigFormat::Toml, dir.path())?;

        let value = serde_json::to_value(MiseConfig::default())?;
        let Some(field_count) = value.as_object().map(serde_json::Map::len) else {
            bail!("MiseConfig must serialize to an object")
        };

        assert_eq!(
            mise_keys_in_layer(&partial).len(),
            field_count,
            "every [mise] field must be listed in mise_keys_in_layer, otherwise a project-local config could set it"
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn empty_mise_section_in_project_local_config_is_accepted() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        let config = load_with_local_config(dir.path(), "[mise]\n")?;

        assert!(!config.mise.enabled);
        Ok(())
    }

    #[serial]
    #[test]
    fn mise_settings_can_come_from_environment_variables() -> Result<()> {
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let _cleanup_enabled = EnvCleanup::set("BIWA_MISE_ENABLED", "true");
        let _cleanup_bin = EnvCleanup::set("BIWA_MISE_BIN", "/usr/local/bin/mise");
        let _cleanup_env = EnvCleanup::set("BIWA_MISE_ENV", "ci");
        let _cleanup_mode = EnvCleanup::set("BIWA_MISE_MODE", "prefix");
        let _cleanup_prefix = EnvCleanup::set("BIWA_MISE_COMMAND_PREFIX", "mise x --");

        let config = load_internal(None, None, None)?;

        assert!(config.mise.enabled);
        assert_eq!(config.mise.bin, "/usr/local/bin/mise");
        assert_eq!(config.mise.env.as_deref(), Some("ci"));
        assert_eq!(config.mise.mode, MiseMode::Prefix);
        assert_eq!(config.mise.command_prefix.as_deref(), Some("mise x --"));
        Ok(())
    }

    #[serial]
    #[test]
    fn mise_bin_must_not_be_a_relative_path() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        let result =
            load_with_global_config(dir.path(), "[mise]\nenabled = true\nbin = \"./bin/mise\"\n");
        let err = match result {
            Err(err) => err.to_string(),
            Ok(_) => bail!("Expected a relative mise.bin to fail"),
        };

        assert!(err.contains("mise.bin"), "unexpected error: {err}");
        Ok(())
    }

    #[serial]
    #[test]
    fn mise_prefix_mode_requires_a_command_prefix() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let _cleanup_prefix = EnvCleanup::remove("BIWA_MISE_COMMAND_PREFIX");

        let result =
            load_with_global_config(dir.path(), "[mise]\nenabled = true\nmode = \"prefix\"\n");
        let err = match result {
            Err(err) => err.to_string(),
            Ok(_) => bail!("Expected prefix mode without command_prefix to fail"),
        };

        assert!(
            err.contains("mise.command_prefix"),
            "unexpected error: {err}"
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn mise_bin_must_not_be_empty_when_enabled() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        let result = load_with_global_config(dir.path(), "[mise]\nenabled = true\nbin = \"\"\n");
        let err = match result {
            Err(err) => err.to_string(),
            Ok(_) => bail!("Expected an empty mise.bin to fail"),
        };

        assert!(err.contains("mise.bin"), "unexpected error: {err}");
        Ok(())
    }

    #[serial]
    #[test]
    fn disabled_mise_settings_are_not_validated() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        let config =
            load_with_global_config(dir.path(), "[mise]\nmode = \"prefix\"\nbin = \"\"\n")?;

        assert!(!config.mise.enabled);
        Ok(())
    }

    #[serial]
    #[test]
    fn rejects_empty_hook_commands() -> Result<()> {
        let dir = tempdir()?;
        fs::write(
            dir.path().join("biwa.toml"),
            "ssh.host = 'h'\nssh.user = 'u'\nhooks.post_sync = '   '\n",
        )?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("h", "u");

        let error = load_internal(Some(dir.path().to_path_buf()).as_ref(), None, None).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Invalid hooks.post_sync: command must not be empty"),
            "unexpected error: {error}"
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn project_hooks_cannot_override_or_extend_global_hooks() -> Result<()> {
        let dir = tempdir()?;
        let home = dir.path().to_path_buf();
        let project = home.join("project");
        let nested = project.join("nested");
        fs::create_dir_all(&nested)?;
        fs::write(home.join("biwa.toml"), "hooks.pre_sync = 'trusted'\n")?;
        fs::write(project.join("biwa.toml"), "hooks.pre_sync = 'untrusted'\n")?;
        fs::write(nested.join(".biwa.toml"), "hooks.post_sync = 'untrusted'\n")?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("h", "u");

        let config = load_internal(Some(&home), None, Some(&nested))?;
        assert_eq!(config.hooks.pre_sync.as_deref(), Some("trusted"));
        assert!(config.hooks.post_sync.is_none());

        fs::remove_file(home.join("biwa.toml"))?;
        let config = load_internal(Some(&home), None, Some(&nested))?;
        assert!(config.hooks.pre_sync.is_none());
        assert!(config.hooks.post_sync.is_none());
        Ok(())
    }

    #[serial]
    #[test]
    fn env_vars_can_be_loaded_from_biwa_env_vars() -> Result<()> {
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        let _cleanup = EnvCleanup::set("BIWA_ENV_VARS", "NODE_ENV");

        let config = load_internal(None, None, None)?;
        let rules = config.env.vars.rules()?;

        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::inherit("NODE_ENV"))));
        Ok(())
    }

    #[serial]
    #[test]
    fn biwa_env_vars_supports_values() -> Result<()> {
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        let _cleanup = EnvCleanup::set("BIWA_ENV_VARS", "NODE_ENV=prod");

        let config = load_internal(None, None, None)?;
        let rules = config.env.vars.rules()?;

        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::value("NODE_ENV", "prod"))));
        Ok(())
    }

    #[serial]
    #[test]
    fn biwa_env_vars_supports_empty_values() -> Result<()> {
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        let _cleanup = EnvCleanup::set("BIWA_ENV_VARS", "NODE_ENV=");

        let config = load_internal(None, None, None)?;
        let rules = config.env.vars.rules()?;

        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::value("NODE_ENV", ""))));
        Ok(())
    }

    #[serial]
    #[test]
    fn biwa_env_vars_extends_existing_config_env_vars() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        fs::write(
            dir.path().join("biwa.toml"),
            "
			[env.vars]
			NODE_ENV = true
		",
        )?;

        let _cleanup = EnvCleanup::set("BIWA_ENV_VARS", "API_KEY");

        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;
        let rules = config.env.vars.rules()?;

        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::inherit("NODE_ENV"))));
        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::inherit("API_KEY"))));
        Ok(())
    }

    #[serial]
    #[test]
    fn biwa_env_vars_supports_patterns() -> Result<()> {
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        let _cleanup = EnvCleanup::set("BIWA_ENV_VARS", "NODE_*");

        let config = load_internal(None, None, None)?;
        assert_eq!(
            config.env.vars.rules()?,
            vec![EnvVarRule::InheritPattern("NODE_*".to_owned()),]
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn load_partial_supports_env_vars_table() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let path = dir.path().join("biwa.toml");
        fs::write(
            &path,
            r#"
			[env]
			forward_method = "export"

			[env.vars]
			NODE_ENV = true
			API_KEY = "secret"
		"#,
        )?;

        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;
        let rules = config.env.vars.rules()?;

        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::inherit("NODE_ENV"))));
        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::value("API_KEY", "secret"))));
        assert_eq!(config.env.forward_method, EnvForwardMethod::Export);
        Ok(())
    }

    #[serial]
    #[test]
    fn load_partial_supports_env_vars_array_of_tables() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let path = dir.path().join("biwa.toml");
        fs::write(
            &path,
            r#"
			[env]
			forward_method = "export"
			vars = [{ NODE_ENV = "production" }, { API_KEY = "secret" }]
		"#,
        )?;

        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;
        let rules = config.env.vars.rules()?;

        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::value(
            "NODE_ENV",
            "production"
        ))));
        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::value("API_KEY", "secret"))));
        Ok(())
    }

    #[serial]
    #[test]
    fn load_partial_supports_env_vars_array_of_tables_with_multiple_entries() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let path = dir.path().join("biwa.toml");
        fs::write(
            &path,
            r#"
			[env]
			forward_method = "export"

			[[env.vars]]
			NODE_ENV = "production"
			API_KEY = "secret"

			[[env.vars]]
			"MATCH_*" = true
			"!EXCLUDE" = true
		"#,
        )?;

        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;
        let rules = config.env.vars.rules()?;

        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::value(
            "NODE_ENV",
            "production"
        ))));
        assert!(rules.contains(&EnvVarRule::Spec(EnvVarSpec::value("API_KEY", "secret"))));
        assert!(rules.contains(&EnvVarRule::InheritPattern("MATCH_*".to_owned())));
        assert!(rules.contains(&EnvVarRule::Exclude(EnvVarSelector::Exact(
            "EXCLUDE".to_owned()
        ))));
        Ok(())
    }

    #[serial]
    #[test]
    fn load_partial_supports_env_var_patterns_in_array_form() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let path = dir.path().join("biwa.toml");
        fs::write(
            &path,
            r#"
			[env]
			forward_method = "export"
			vars = ["NODE_*", "!*PATH", "NODE_ENV"]
		"#,
        )?;

        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;
        assert_eq!(
            config.env.vars.rules()?,
            vec![
                EnvVarRule::InheritPattern("NODE_*".to_owned()),
                EnvVarRule::Spec(EnvVarSpec::inherit("NODE_ENV")),
                EnvVarRule::Exclude(EnvVarSelector::Pattern("*PATH".to_owned())),
            ]
        );
        Ok(())
    }

    #[rstest]
    #[case::toml(
        "ssh.host = 'toml'\nssh.user = 'user'\nhooks.pre_sync = 'toml'",
        "toml",
        "toml"
    )]
    #[case::json(
        r#"{ "ssh": { "host": "json", "user": "user" }, "hooks": { "pre_sync": "json" } }"#,
        "json",
        "json"
    )]
    #[case::json5(
        "{ ssh: { host: 'json5', user: 'user' }, hooks: { pre_sync: 'json5' } }",
        "json5",
        "json5"
    )]
    #[case::yaml(
        "ssh:\n  host: yaml\n  user: user\nhooks:\n  pre_sync: yaml",
        "yaml",
        "yaml"
    )]
    // `#[serial]` must come after every `#[case]`: `rstest` attaches attributes that
    // precede a `#[case]` to that single case only, and forwards just the trailing ones
    // to every generated case. Placing it before `#[rstest]` fails to compile because
    // `serial_test` drops the function arguments.
    #[serial]
    fn format_extensions(
        #[case] content: &str,
        #[case] ext: &str,
        #[case] expected: &str,
    ) -> Result<()> {
        let dir = tempdir()?;
        let file_path = dir.path().join(format!("biwa.{ext}"));
        fs::write(&file_path, content)?;

        let config = load_internal(Some(dir.path().to_path_buf()).as_ref(), None, None)?;
        assert_eq!(config.hooks.pre_sync.as_deref(), Some(expected));
        Ok(())
    }

    #[serial]
    #[test]
    fn traversal_precedence() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path();
        let subdir = root.join("subdir");
        let nested = subdir.join("nested");
        fs::create_dir_all(&nested)?;

        fs::write(
            root.join("biwa.toml"),
            "ssh.host = \"root\"\nssh.user = \"user\"\n",
        )?;
        fs::write(
            subdir.join("biwa.toml"),
            "ssh.host = \"subdir\"\nssh.user = \"user\"\n",
        )?;

        let config = load_internal(None, None, Some(nested).as_ref())?;
        assert_eq!(config.ssh.host, "subdir");
        Ok(())
    }

    #[serial]
    #[test]
    fn direct_commands_override_lower_priority_layers() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path();
        let subdir = root.join("subdir");
        fs::create_dir_all(&subdir)?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");

        fs::write(
            root.join("biwa.toml"),
            "
[direct]
[direct.commands]
parent = []
",
        )?;
        fs::write(
            subdir.join("biwa.toml"),
            r#"
[direct]
[direct.commands]
child = ["--skip-sync"]
"#,
        )?;

        let config = load_internal(None, None, Some(&subdir))?;

        assert_eq!(
            config.direct.commands,
            BTreeMap::from([("child".to_owned(), vec!["--skip-sync".to_owned()])])
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn traversal_stops_at_home() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let root = dir.path();
        let home = root.join("home");
        let project = home.join("project");
        fs::create_dir_all(&project)?;

        // Config in root (parent of home) - should NOT be loaded if traversal stops at home
        fs::write(root.join("biwa.toml"), r#"ssh.host = "outside""#)?;

        // We need to initialize the home dir so it's a valid path for test logic if needed
        fs::create_dir_all(&home)?;

        let config = load_internal(Some(&home), None, Some(&project))?;

        assert_ne!(config.ssh.host, "outside");
        assert_eq!(config.ssh.host, "test-host");
        Ok(())
    }

    #[serial]
    #[test]
    fn xdg_precedence() -> Result<()> {
        let dir = tempdir()?;
        let home = dir.path().join("home");
        let config_home = home.join(".config");
        fs::create_dir_all(config_home.join("biwa"))?;

        fs::write(
            config_home.join("biwa/config.toml"),
            "ssh.host = \"xdg\"\nssh.user = \"user\"\n",
        )?;

        let config = load_internal(Some(home).as_ref(), Some(config_home).as_ref(), None)?;
        assert_eq!(config.ssh.host, "xdg");
        Ok(())
    }

    #[serial]
    #[test]
    fn cwd_is_dot_config() -> Result<()> {
        let dir = tempdir()?;
        let project = dir.path().join("project");
        let dot_config = project.join(".config");
        let biwa_dir = dot_config.join("biwa");
        fs::create_dir_all(&biwa_dir)?;

        // Standard config locatable from 'project' layer
        fs::write(
            dot_config.join("biwa.toml"),
            "ssh.host = \"standard\"\nssh.user = \"user\"\n",
        )?;

        // Weird config only locatable if '.config' is a layer
        fs::write(
            dot_config.join(".biwa.toml"),
            "ssh.host = \"weird\"\nssh.user = \"user\"\n",
        )?;

        // CWD is .config
        let config = load_internal(None, None, Some(&dot_config))?;

        // Should skip .config layer and only use project layer -> "standard"
        assert_eq!(config.ssh.host, "standard");
        Ok(())
    }

    #[serial]
    #[test]
    fn nested_within_dot_config() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let project = dir.path().join("project");
        let dot_config = project.join(".config");
        let subdir = dot_config.join("subdir");
        fs::create_dir_all(&subdir)?;

        // A config file that would ONLY be found if we treat '.config' as a project layer
        // layer '.config' -> candidates: .config/biwa, .config/.biwa, ...
        // matches .config/.biwa.toml
        //
        // layer 'project' -> candidates: project/biwa, project/.biwa, project/.config/biwa
        // does NOT match project/.config/.biwa.toml (only .config/biwa)
        fs::write(dot_config.join(".biwa.toml"), r#"ssh.host = "weird""#)?;

        let config = load_internal(None, None, Some(&subdir))?;

        // Should NOT load "weird" because .config dir should be skipped as a layer
        assert_ne!(config.ssh.host, "weird");
        assert_eq!(config.ssh.host, "test-host");
        Ok(())
    }

    #[serial]
    #[test]
    fn strict_global_config() -> Result<()> {
        let dir = tempdir()?;
        let home = dir.path().join("home");
        let config_home = home.join(".config");
        fs::create_dir_all(config_home.join("biwa"))?;

        // Multiple global configs should fail
        fs::write(home.join("biwa.toml"), r#"ssh.host = "home""#)?;
        fs::write(config_home.join("biwa/config.toml"), r#"ssh.host = "xdg""#)?;

        let result = load_internal(Some(home).as_ref(), Some(config_home).as_ref(), None);
        assert_matches!(result, Err(_));
        Ok(())
    }

    #[serial]
    #[test]
    fn strict_local_config() -> Result<()> {
        let dir = tempdir()?;
        // Multiple local configs in same dir should fail
        fs::write(dir.path().join("biwa.toml"), r#"ssh.host = "toml""#)?;
        fs::write(
            dir.path().join(".biwa.json"),
            r#"{"ssh": {"host": "json"}}"#,
        )?;

        let result = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref());
        assert_matches!(result, Err(_));
        Ok(())
    }

    #[serial]
    #[test]
    fn missing_required_config_values_error_when_no_sources_exist() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = clear_required_ssh_env();

        let result = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref());
        let err = match result {
            Err(err) => err.to_string(),
            Ok(_) => bail!("Expected missing required config values to fail"),
        };

        assert!(err.contains("ssh.host (or BIWA_SSH_HOST)"));
        assert!(!err.contains("ssh.user (or BIWA_SSH_USER)"));
        Ok(())
    }

    #[serial]
    #[test]
    fn user_may_be_supplied_by_openssh_config() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = clear_required_ssh_env();
        fs::write(dir.path().join("biwa.toml"), r#"ssh.host = "configured""#)?;

        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;
        assert_eq!(config.ssh.host, "configured");
        assert_eq!(config.ssh.user, None);
        Ok(())
    }

    #[serial]
    #[test]
    fn env_vars_can_satisfy_required_ssh_settings_without_files() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = clear_required_ssh_env();

        let _cleanup1 = EnvCleanup::set("BIWA_SSH_HOST", "env-host");
        let _cleanup2 = EnvCleanup::set("BIWA_SSH_USER", "env-user");

        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;

        assert_eq!(config.ssh.host, "env-host");
        assert_eq!(config.ssh.user.as_deref(), Some("env-user"));
        Ok(())
    }

    #[serial]
    #[test]
    fn conflict_root_and_dot_config() -> Result<()> {
        let dir = tempdir()?;
        // Test multiple "local" configs (one within .config) should fail
        fs::write(dir.path().join("biwa.toml"), r#"ssh.host = "root""#)?;

        let dot_config = dir.path().join(".config");
        fs::create_dir_all(&dot_config)?;
        fs::write(
            dot_config.join("biwa.toml"),
            "ssh.host = \"dotconfig\"\nssh.user = \"user\"\n",
        )?;

        // Should error because we found >1 config for the same dir scope
        let result = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref());
        assert_matches!(result, Err(_));
        Ok(())
    }

    #[serial]
    #[test]
    fn local_dot_config_support() -> Result<()> {
        let dir = tempdir()?;
        let dot_config = dir.path().join(".config");
        fs::create_dir_all(&dot_config)?;

        fs::write(
            dot_config.join("biwa.toml"),
            "ssh.host = \"dotconfig\"\nssh.user = \"user\"\n",
        )?;

        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;
        assert_eq!(config.ssh.host, "dotconfig");
        Ok(())
    }

    #[serial]
    #[test]
    fn ignored_xdg_biwa_biwa() -> Result<()> {
        let dir = tempdir()?;
        let home = dir.path().join("home");
        let config_home = home.join(".config");
        fs::create_dir_all(config_home.join("biwa"))?;

        // This should be ignored: ~/.config/biwa/biwa.toml
        fs::write(
            config_home.join("biwa/biwa.toml"),
            r#"ssh.host = "ignored""#,
        )?;

        // This is a valid global config: ~/biwa.toml
        // We use this to verify that the other one was indeed ignored and didn't conflict/override.
        fs::write(
            home.join("biwa.toml"),
            "ssh.host = \"fallback\"\nssh.user = \"user\"\n",
        )?;

        let config = load_internal(Some(home).as_ref(), Some(config_home).as_ref(), None)?;

        // Should load "fallback", NOT "ignored"
        assert_eq!(config.ssh.host, "fallback");
        Ok(())
    }

    #[serial]
    #[test]
    fn environment_paths_expand_the_home_marker() -> Result<()> {
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("host", "user");
        let _key_path = EnvCleanup::set("BIWA_SSH_KEY_PATH", "~/.ssh/env_key");
        let _known_hosts = EnvCleanup::set("BIWA_SSH_KNOWN_HOSTS", "~/.ssh/env_known_hosts");
        // `state_dir` has no configuration field bound to the environment; it is resolved
        // on demand, and must expand the same way.
        let _state_dir = EnvCleanup::set("BIWA_STATE_DIR", "~/biwa-state-env");
        let _cache_path = EnvCleanup::set("BIWA_SYNC_SFTP_CACHE_PATH", "~/.cache/biwa-env");

        let config = load_internal(None, None, None)?;

        if let Some(home) = homedir::my_home().ok().flatten() {
            assert_eq!(config.ssh.key_path, Some(home.join(".ssh/env_key")));
            assert_eq!(
                config.ssh.known_hosts,
                Some(home.join(".ssh/env_known_hosts"))
            );
            assert_eq!(
                config.sync.sftp.cache.path,
                Some(home.join(".cache/biwa-env"))
            );
            assert_eq!(config.resolved_state_dir(), home.join("biwa-state-env"));
        }
        Ok(())
    }

    #[serial]
    #[test]
    fn find_nearest_config_file_prefers_the_innermost_layer() -> Result<()> {
        let dir = tempdir()?;
        let home = dir.path().join("home");
        let project = home.join("project");
        let nested = project.join("src");
        fs::create_dir_all(&nested)?;
        fs::write(home.join("biwa.toml"), "ssh.host = \"global\"\n")?;
        fs::write(project.join("biwa.toml"), "ssh.host = \"project\"\n")?;

        assert_eq!(
            Config::find_nearest_config_file_with(Some(&home), None, Some(&nested))?,
            Some((project.join("biwa.toml"), ConfigFormat::Toml))
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn find_nearest_config_file_falls_back_to_the_global_layer() -> Result<()> {
        let dir = tempdir()?;
        let home = dir.path().join("home");
        let config_home = home.join(".config");
        let project = home.join("project");
        fs::create_dir_all(&project)?;
        fs::create_dir_all(config_home.join("biwa"))?;
        fs::write(
            config_home.join("biwa/config.toml"),
            "ssh.host = \"global\"\n",
        )?;

        assert_eq!(
            Config::find_nearest_config_file_with(Some(&home), Some(&config_home), Some(&project))?,
            Some((config_home.join("biwa/config.toml"), ConfigFormat::Toml))
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn find_nearest_config_file_reports_no_configuration() -> Result<()> {
        let dir = tempdir()?;
        let home = dir.path().join("home");
        let project = home.join("project");
        fs::create_dir_all(&project)?;

        assert_eq!(
            Config::find_nearest_config_file_with(Some(&home), None, Some(&project))?,
            None
        );
        Ok(())
    }

    #[test]
    fn local_config_candidates_skip_the_dot_config_layer() {
        assert_eq!(local_config_candidates(Path::new("/project/.config")), None);
        assert_eq!(
            local_config_candidates(Path::new("/project")),
            Some(vec![
                PathBuf::from("/project/biwa"),
                PathBuf::from("/project/.biwa"),
                PathBuf::from("/project/.config/biwa"),
            ])
        );
    }

    #[test]
    fn local_config_layers_stop_at_the_home_directory() {
        assert_eq!(
            local_config_layers(
                Some(&PathBuf::from("/home/user")),
                Path::new("/home/user/project/src")
            ),
            vec![
                PathBuf::from("/home/user/project/src"),
                PathBuf::from("/home/user/project"),
            ]
        );
    }

    #[serial]
    #[test]
    fn find_single_config_logic() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path();

        // 1. No config
        let result = find_single_config(&[root.join("biwa")]);
        assert!(result?.is_none());

        // 2. Single config
        fs::write(root.join("biwa.toml"), "")?;
        let result = find_single_config(&[root.join("biwa")]);
        let (path, format) = result?.ok_or_else(|| color_eyre::eyre::eyre!("Expected Some"))?;
        assert_eq!(path, root.join("biwa.toml"));
        assert_eq!(format, ConfigFormat::Toml);

        // 3. Multiple formats for same base -> Error (Strictness)
        // Note: find_single_config logic checks across extensions for a single base too?
        // "Multiple configuration files found in the same scope"
        fs::write(root.join("biwa.json"), "{}")?;
        let result = find_single_config(&[root.join("biwa")]);
        assert_matches!(result, Err(_));

        // Cleanup for next check
        fs::remove_file(root.join("biwa.toml"))?;
        fs::remove_file(root.join("biwa.json"))?;

        // 4. Multiple bases in list -> Error if both exist
        // e.g. biwa.toml and .biwa.toml
        fs::write(root.join("biwa.toml"), "")?;
        fs::write(root.join(".biwa.toml"), "")?;
        let result = find_single_config(&[root.join("biwa"), root.join(".biwa")]);
        assert_matches!(result, Err(_));
        Ok(())
    }

    #[serial]
    #[test]
    fn nested_path_resolution() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path();
        let subdir = root.join("subdir");
        fs::create_dir_all(&subdir)?;

        // Parent config defines a remote path
        // remote_root is a remote SSH path, so it should NOT be resolved locally
        fs::write(
            root.join("biwa.toml"),
            r#"
[sync]
remote_root = "libs"
"#,
        )?;

        // Child config overrides something else, but inherits remote_root
        fs::write(
            subdir.join("biwa.toml"),
            r#"
[ssh]
host = "child"
user = "user"
"#,
        )?;

        // Load config from subdir
        let config = load_internal(None, None, Some(&subdir))?;

        // remote_root should remain as the raw value from the config file
        assert_eq!(
            config.sync.remote_root,
            PathBuf::from("libs"),
            "remote_root is a remote SSH path and should not be resolved locally"
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn local_config_root_dot_config_biwa() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let project = dir.path().join("project");
        let dot_config = project.join(".config");
        fs::create_dir_all(&dot_config)?;

        // remote_root is a remote SSH path, so it should NOT be resolved locally
        fs::write(
            dot_config.join("biwa.toml"),
            r#"
[sync]
remote_root = "libs"
"#,
        )?;

        let config = load_internal(None, None, Some(&project))?;

        assert_eq!(
            config.sync.remote_root,
            PathBuf::from("libs"),
            "remote_root is a remote SSH path and should not be resolved locally"
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn global_config_root_home_and_xdg() -> Result<()> {
        let dir = tempdir()?;
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("test-host", "test-user");
        let home = dir.path().join("home");
        let config_home = home.join(".config");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(config_home.join("biwa"))?;

        // Global config at ~/biwa.toml — remote_root is a remote path, should not be resolved locally
        fs::write(
            home.join("biwa.toml"),
            r#"
[sync]
remote_root = "global_libs"
"#,
        )?;

        let config = load_internal(Some(&home), Some(&config_home), None)?;
        assert_eq!(
            config.sync.remote_root,
            PathBuf::from("global_libs"),
            "remote_root is a remote SSH path and should not be resolved locally"
        );

        // Only one global config is allowed; remove the home config before testing the XDG variant.
        fs::remove_file(home.join("biwa.toml"))?;

        // Override with XDG-style global config at ~/.config/biwa/config.toml
        fs::write(
            config_home.join("biwa/config.toml"),
            r#"
[sync]
remote_root = "xdg_libs"
"#,
        )?;

        let config = load_internal(Some(&home), Some(&config_home), None)?;
        assert_eq!(
            config.sync.remote_root,
            PathBuf::from("xdg_libs"),
            "remote_root is a remote SSH path and should not be resolved locally"
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn relative_key_path_resolved_against_source_config() -> Result<()> {
        // Layout:
        //   /parent/biwa.toml       -> sets ssh.key_path = "my_key"
        //   /parent/my_key          -> the key file
        //   /parent/child/biwa.toml -> overrides ssh.host only
        let parent = tempdir()?;
        let child = parent.path().join("child");
        fs::create_dir_all(&child)?;

        fs::write(
            parent.path().join("biwa.toml"),
            "[ssh]\nkey_path = \"my_key\"\n",
        )?;
        fs::write(parent.path().join("my_key"), "fake key")?;
        fs::write(
            child.join("biwa.toml"),
            "[ssh]\nhost = \"other.host\"\nuser = \"user\"\n",
        )?;

        let config = load_internal(None, None, Some(&child))?;

        // key_path should be resolved to parent/my_key, not child/my_key
        let resolved = config
            .ssh
            .key_path
            .ok_or_else(|| color_eyre::eyre::eyre!("key_path should be set"))?;
        let expected = parent.path().join("my_key");
        assert_eq!(resolved, expected);
        Ok(())
    }

    #[serial]
    #[test]
    fn state_dir_resolves_relative_to_config_root() -> Result<()> {
        let dir = tempdir()?;
        let config_path = dir.path().join("biwa.toml");
        fs::write(
            &config_path,
            r#"
state_dir = "state/dir"

[ssh]
host = "host"
user = "user"
"#,
        )?;

        let _cleanup = EnvCleanup::remove("BIWA_STATE_DIR");
        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;
        assert_eq!(config.resolved_state_dir(), dir.path().join("state/dir"));
        Ok(())
    }

    #[serial]
    #[test]
    fn sync_cache_path_resolves_relative_to_config_root() -> Result<()> {
        let dir = tempdir()?;
        let config_path = dir.path().join("biwa.toml");
        fs::write(
            &config_path,
            r#"
[ssh]
host = "host"
user = "user"

[sync.sftp.cache]
path = "cache/dir"
"#,
        )?;

        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;
        assert_eq!(
            config.sync.sftp.cache.path,
            Some(dir.path().join("cache/dir"))
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn biwa_state_dir_env_overrides_config_state_dir() -> Result<()> {
        let dir = tempdir()?;
        let env_state_dir = tempdir()?;
        let config_path = dir.path().join("biwa.toml");
        fs::write(
            &config_path,
            r#"
state_dir = "from/config"

[ssh]
host = "host"
user = "user"
"#,
        )?;

        let _cleanup = EnvCleanup::set(
            "BIWA_STATE_DIR",
            env_state_dir
                .path()
                .to_str()
                .ok_or_else(|| color_eyre::eyre::eyre!("utf8 path expected"))?,
        );
        let config = load_internal(None, None, Some(dir.path().to_path_buf()).as_ref())?;
        assert_eq!(config.resolved_state_dir(), env_state_dir.path());
        Ok(())
    }

    #[serial]
    #[test]
    fn state_dir_defaults_to_xdg_when_unset() -> Result<()> {
        let _cleanup = EnvCleanup::remove("BIWA_STATE_DIR");
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("host", "user");
        let config = load_internal(None, None, None)?;
        assert_eq!(config.resolved_state_dir(), default_state_dir());
        Ok(())
    }

    #[serial]
    #[test]
    fn direct_bin_dir_default_uses_xdg_data_home() -> Result<()> {
        let xdg_data_home = tempfile::tempdir()?;
        let _cleanup = EnvCleanup::remove("BIWA_DIRECT_BIN_DIR");
        let _cleanup_xdg = EnvCleanup::set(
            "XDG_DATA_HOME",
            xdg_data_home
                .path()
                .to_str()
                .ok_or_else(|| color_eyre::eyre::eyre!("utf8 path expected"))?,
        );
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("host", "user");

        let config = load_internal(None, None, None)?;

        assert_eq!(
            config.direct.resolved_bin_dir(),
            xdg_data_home.path().join("biwa/bin")
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn direct_bin_dir_rejects_empty_environment_value() {
        let _cleanup = EnvCleanup::set("BIWA_DIRECT_BIN_DIR", "");
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("host", "user");

        let error = load_internal(None, None, None)
            .expect_err("an empty direct shim directory should be rejected");

        assert!(
            error.to_string().contains("direct.bin_dir"),
            "error was: {error:?}"
        );
    }

    #[serial]
    #[test]
    fn direct_bin_dir_resolves_relative_environment_value() -> Result<()> {
        let cwd = env::current_dir()?;
        let _cleanup = EnvCleanup::set("BIWA_DIRECT_BIN_DIR", "relative-bin");
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("host", "user");

        let config = load_internal(None, None, None)?;

        assert_eq!(config.direct.resolved_bin_dir(), cwd.join("relative-bin"));
        Ok(())
    }

    #[cfg(unix)]
    #[serial]
    #[test]
    fn direct_bin_dir_rejects_path_separator() {
        let _cleanup = EnvCleanup::set("BIWA_DIRECT_BIN_DIR", "/tmp/first:/tmp/second");
        let (_cleanup_host, _cleanup_user) = set_required_ssh_env("host", "user");

        let error = load_internal(None, None, None)
            .expect_err("multiple PATH entries should not be accepted as one shim directory");

        assert!(
            error.to_string().contains("must not contain `:`"),
            "error was: {error:?}"
        );
    }

    #[serial]
    #[test]
    fn load_partial_invalid_toml() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        // Write invalid TOML
        fs::write(&path, "invalid = = toml")?;

        let result = Config::load_partial(&path, ConfigFormat::Toml, dir.path());
        let err = match result {
            Err(e) => e.to_string(),
            Ok(_) => bail!("Expected parsing error for invalid TOML"),
        };
        assert!(
            err.contains("Failed to parse TOML"),
            "Error string mismatch: {err}"
        );
        Ok(())
    }

    #[test]
    fn removed_ssh_password_has_migration_error() -> Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("biwa.toml");
        fs::write(&path, "[ssh]\nhost = 'example.test'\npassword = true\n")?;
        let Err(error) = Config::load_partial(&path, ConfigFormat::Toml, dir.path()) else {
            bail!("removed password field must not be ignored")
        };
        let message = error.to_string();
        assert!(message.contains("ssh.password was removed"));
        assert!(message.contains("BIWA_SSH_PASSWORD"));
        Ok(())
    }

    #[serial]
    #[test]
    fn load_partial_invalid_yaml() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.yaml");
        // Write invalid YAML
        fs::write(&path, "invalid:\n  - \n    - :\n")?;

        let result = Config::load_partial(&path, ConfigFormat::Yaml, dir.path());
        let err = match result {
            Err(e) => e.to_string(),
            Ok(_) => bail!("Expected parsing error for invalid YAML"),
        };
        assert!(
            err.contains("Failed to parse YAML"),
            "Error string mismatch: {err}"
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn load_partial_invalid_json() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.json");
        // Write invalid JSON
        fs::write(&path, r#"{"invalid": true"#)?;

        let result = Config::load_partial(&path, ConfigFormat::Json, dir.path());
        let err = match result {
            Err(e) => e.to_string(),
            Ok(_) => bail!("Expected parsing error for invalid JSON"),
        };
        assert!(
            err.contains("Failed to parse JSON"),
            "Error string mismatch: {err}"
        );
        Ok(())
    }

    #[serial]
    #[test]
    fn load_partial_valid_json5() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.json5");
        // Write valid JSON5 (with comments and trailing commas)
        fs::write(
            &path,
            r#"
			{
				// This is a comment
				"ssh": {
					"port": 2222,
				}
			}
			"#,
        )?;

        let result = Config::load_partial(&path, ConfigFormat::Json5, dir.path());
        assert!(result.is_ok(), "Failed to parse valid JSON5");
        Ok(())
    }

    #[serial]
    #[test]
    fn sync_exclude_resolution() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        fs::write(
            &path,
            r#"
[sync]
exclude = ["relative/path", "/absolute/path"]
"#,
        )?;

        let partial = Config::load_partial(&path, ConfigFormat::Toml, dir.path())?;

        let expected_root = canonicalize(dir.path()).unwrap_or_else(|_| dir.path().to_path_buf());
        let expected_root = expected_root.to_string_lossy().into_owned();
        let expected_root = expected_root.trim_end_matches('/');

        let exclude = partial.sync.exclude.expect("exclude should be parsed");
        assert_eq!(exclude.len(), 2);
        assert_eq!(
            exclude.first(),
            Some(&format!("{expected_root}/relative/path"))
        );
        assert_eq!(exclude.get(1), Some(&"/absolute/path".to_owned()));

        Ok(())
    }
}
