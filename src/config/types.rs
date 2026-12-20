use crate::duration::HumanDuration;
use crate::env_vars::{EnvForwardMethod, EnvVars};
use alloc::collections::BTreeMap;
use core::fmt;
use core::str::FromStr;
use derive_more::Deref;
use schemars::JsonSchema;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use std::{env, path::PathBuf};

/// Maximum allowed umask value (0o777 = 511). Three digits (owner/group/other) only.
const UMASK_MAX: u32 = 0o777;

/// Umask value for SSH execution and sync, stored as a normalized 3-digit octal string.
///
/// Deserializes from a string parsed as octal (e.g. `"077"`, `"022"`). Only the lower three
/// digits (owner/group/other) are supported. To set the first digit (setuid/setgid/sticky),
/// run `umask` manually on the remote server. Always serialized as a 3-digit octal string.
#[derive(Debug, Clone, Deref, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(transparent)]
pub struct Umask(String);

impl Umask {
    /// Returns the umask as a `u32` (e.g. for permission calculations).
    #[must_use]
    pub fn as_u32(&self) -> u32 {
        // Validated at deserialization; only valid octal digits.
        u32::from_str_radix(&self.0, 8).expect("umask stored as valid octal")
    }
}

impl Default for Umask {
    fn default() -> Self {
        Self("077".to_owned())
    }
}

impl fmt::Display for Umask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for Umask {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let n = u32::from_str_radix(s, 8)
            .map_err(|e| format!("Invalid umask (expected octal): {s} ({e})"))?;
        validate_umask(n)?;
        Ok(Self(format!("{n:03o}")))
    }
}

impl<'de> Deserialize<'de> for Umask {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Self::from_str(&s).map_err(D::Error::custom)
    }
}

/// Ensures the umask value is within the valid range (0..=0o777).
fn validate_umask(n: u32) -> Result<(), String> {
    if n > UMASK_MAX {
        Err(format!("umask must be between 0 and 0o777 (got {n:#o})"))
    } else {
        Ok(())
    }
}

/// Default values for schema generation; must match `#[config(default = ...)]` in this module.
mod schema_defaults {
    use std::path::PathBuf;

    /// Default for `SshConfig::host` in schema.
    #[must_use]
    pub fn ssh_host() -> String {
        "cse.unsw.edu.au".to_owned()
    }

    /// Default `true` value used by boolean configuration fields.
    #[must_use]
    pub const fn bool_true() -> bool {
        true
    }

    /// Default for `SyncConfig::remote_root` in schema.
    #[must_use]
    pub fn sync_remote_root() -> PathBuf {
        PathBuf::from("~/.cache/biwa/projects")
    }

    /// Default for `SyncConfig::exclude` in schema.
    #[must_use]
    pub fn sync_exclude() -> Vec<String> {
        vec![
            "**/.git/**".to_owned(),
            "**/target/**".to_owned(),
            "**/node_modules/**".to_owned(),
        ]
    }

    /// Default for `SyncConfig::auto` in schema.
    #[must_use]
    pub const fn sync_auto() -> bool {
        true
    }

    /// Default for `SyncConfig::default_to_git_root` in schema.
    #[must_use]
    pub const fn sync_default_to_git_root() -> bool {
        true
    }

    /// Default for `SyncSftpConfig::max_files_to_sync` in schema.
    #[must_use]
    pub const fn max_files_to_sync() -> usize {
        100
    }

    /// Default for `CleanConfig::auto` in schema.
    #[must_use]
    pub const fn clean_auto() -> bool {
        true
    }

    /// Default for `MiseConfig::bin` in schema.
    #[must_use]
    pub fn mise_bin() -> String {
        "mise".to_owned()
    }

    /// JSON Schema for [`CleanConfig::quota_thresholds`]: keys are quota percentages 0–100 only.
    #[must_use]
    pub fn clean_quota_thresholds_schema(
        generator: &mut schemars::SchemaGenerator,
    ) -> schemars::Schema {
        use super::HumanDuration;
        let value_schema = generator.subschema_for::<HumanDuration>();
        let mut pattern_props = serde_json::Map::new();
        pattern_props.insert("^(100|[0-9]{1,2})$".to_owned(), value_schema.to_value());
        serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "default": {},
            "patternProperties": pattern_props,
        })
        .try_into()
        .expect("valid quota_thresholds subschema")
    }

    /// JSON Schema for [`DirectConfig::bin_dir`]: null or a non-empty path string.
    #[must_use]
    pub fn direct_bin_dir_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        serde_json::json!({
            "type": ["string", "null"],
            "minLength": 1,
        })
        .try_into()
        .expect("valid direct bin_dir subschema")
    }

    /// JSON Schema for [`DirectConfig::commands`]: safe exact executable names only.
    #[must_use]
    pub fn direct_commands_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let value_schema = generator.subschema_for::<Vec<String>>();
        serde_json::json!({
            "type": "object",
            "additionalProperties": value_schema.to_value(),
            "default": {},
            "propertyNames": {
                "allOf": [
                    {"pattern": "^[A-Za-z0-9._+][A-Za-z0-9._+-]*$"},
                    {"not": {"enum": [".", "..", "biwa", "biwa.exe"]}},
                    {"not": {"pattern": "^\\.biwa-"}},
                ],
            },
        })
        .try_into()
        .expect("valid direct commands subschema")
    }
}

/// Root configuration struct for biwa.
#[derive(confique::Config, Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Config {
    /// SSH connection configuration.
    #[config(nested)]
    #[schemars(default)]
    pub ssh: SshConfig,
    /// Remote synchronization configuration.
    #[config(nested)]
    #[schemars(default)]
    pub sync: SyncConfig,
    /// Environment variables configuration.
    #[config(nested)]
    #[schemars(default)]
    pub env: EnvConfig,
    /// Local lifecycle hooks for synchronization.
    #[config(nested)]
    #[schemars(default)]
    pub hooks: HooksConfig,
    /// mise integration for remote command environments.
    ///
    /// Read only from global configuration or `BIWA_MISE_*` environment variables.
    #[config(nested)]
    #[schemars(default)]
    pub mise: MiseConfig,
    /// Local state directory for connection tracking and daemon PID files.
    ///
    /// If unset, biwa uses an XDG/platform default path. `BIWA_STATE_DIR` always
    /// takes precedence over this setting.
    pub state_dir: Option<PathBuf>,
    /// Cleanup configuration for stale remote directories.
    #[config(nested)]
    #[schemars(default)]
    pub clean: CleanConfig,
    /// Direct command shim configuration.
    #[config(nested)]
    #[schemars(default)]
    pub direct: DirectConfig,
}

impl Default for Config {
    fn default() -> Self {
        confique::Config::builder()
            .load()
            .expect("Failed to build default config")
    }
}

/// Authentication mode requested for the SSH connection.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AuthMode {
    /// Discover and use public keys without falling back to passwords.
    #[default]
    PublicKey,
    /// Use password authentication only.
    Password,
}

impl AuthMode {
    /// Returns the configuration spelling used by environment propagation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PublicKey => "public-key",
            Self::Password => "password", // betterleaks:allow (auth method name)
        }
    }
}

/// Policy for verifying an SSH server's host key.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum HostKeyChecking {
    /// Require an existing matching entry in the known-hosts file.
    #[default]
    Strict,
    /// Record an unknown host key, but reject changed keys.
    AcceptNew,
    /// Accept every host key. Intended only for isolated tests and debugging.
    Insecure,
}

impl HostKeyChecking {
    /// Returns the configuration spelling used by environment propagation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::AcceptNew => "accept-new",
            Self::Insecure => "insecure",
        }
    }
}

/// SSH connection settings.
#[derive(confique::Config, Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SshConfig {
    /// Hostname or IP address of the remote host.
    #[config(default = "cse.unsw.edu.au", env = "BIWA_SSH_HOST")]
    #[schemars(default = "crate::config::types::schema_defaults::ssh_host")]
    pub host: String,
    /// Optional port override. If unset, uses OpenSSH config and then port 22.
    #[config(env = "BIWA_SSH_PORT")]
    pub port: Option<u16>,
    /// Optional username. If unset, uses the matching OpenSSH `User` value.
    #[config(env = "BIWA_SSH_USER")]
    pub user: Option<String>,
    /// Whether to read `~/.ssh/config` when resolving the target.
    #[config(default = true, env = "BIWA_SSH_USE_CONFIG")]
    #[schemars(default = "crate::config::types::schema_defaults::bool_true")]
    #[expect(
        clippy::struct_field_names,
        reason = "the public ssh.use_ssh_config key is intentionally explicit"
    )]
    pub use_ssh_config: bool,
    /// Optional path to the SSH private key.
    #[config(env = "BIWA_SSH_KEY_PATH")]
    pub key_path: Option<PathBuf>,
    /// Policy for verifying the SSH server's host key.
    #[config(default = "strict", env = "BIWA_SSH_HOST_KEY_CHECKING")]
    #[schemars(default)]
    pub host_key_checking: HostKeyChecking,
    /// Optional known-hosts file override.
    #[config(env = "BIWA_SSH_KNOWN_HOSTS")]
    pub known_hosts: Option<PathBuf>,
    /// Authentication mode. Password authentication must be selected explicitly.
    #[config(default = "public-key", env = "BIWA_SSH_AUTH")]
    #[schemars(default)]
    pub auth: AuthMode,
    /// Umask to apply before executing commands and creating directories (3-digit octal: owner/group/other).
    /// To set the first digit (setuid/setgid/sticky), run `umask` manually on the remote server.
    /// Note that you cannot loosen the default umask set by the server (e.g., 027 in UNSW CSE).
    /// You need to use `chmod` manually if you want looser permissions. However, this umask setting
    /// cannot restrict manual permission modifications via `chmod` (be careful with `chmod +x` or `+r`).
    #[config(default = "077", env = "BIWA_SSH_UMASK")]
    #[schemars(default)]
    pub umask: Umask,
}

impl Default for SshConfig {
    fn default() -> Self {
        Config::default().ssh
    }
}

/// The synchronization engine to use.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SyncEngine {
    /// Use SFTP for synchronization.
    #[default]
    Sftp,
    /// Use Mutagen for synchronization.
    Mutagen,
}

/// Strategy for enforcing file permissions during SFTP upload.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SftpPermissions {
    /// Delete the file before creating it with the correct permissions.
    /// This is the most compatible strategy as it works on all SFTP servers.
    #[default]
    Recreate,
    /// Use the SFTP `setstat` operation to set permissions after writing.
    /// Some servers (e.g. UNSW CSE) reject this operation.
    Setstat,
}

/// Sync state cache settings for the SFTP engine.
#[derive(confique::Config, Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SyncSftpCacheConfig {
    /// Reuse cached local and remote file hashes while a file's metadata fingerprint is unchanged.
    ///
    /// The local fingerprint covers size and modification time, plus change time
    /// and inode on Unix. The remote fingerprint covers size, modification time,
    /// and change time.
    #[config(default = true, env = "BIWA_SYNC_SFTP_CACHE_ENABLED")]
    #[schemars(default = "crate::config::types::schema_defaults::bool_true")]
    pub enabled: bool,
    /// Directory to store sync cache files in.
    ///
    /// If unset, biwa uses the `sync_cache` subdirectory of the state directory.
    #[config(env = "BIWA_SYNC_SFTP_CACHE_PATH")]
    pub path: Option<PathBuf>,
    /// Periodically re-hash every remote file instead of trusting cached remote hashes.
    ///
    /// Remote fingerprints have no inode component and depend on the remote
    /// filesystem reporting timestamp changes faithfully, so biwa re-hashes the
    /// whole remote directory once a day. Disabling this trusts cached remote
    /// hashes until their fingerprint changes.
    #[config(default = true, env = "BIWA_SYNC_SFTP_CACHE_AUTO_REVALIDATE")]
    #[schemars(default = "crate::config::types::schema_defaults::bool_true")]
    pub auto_revalidate: bool,
}

impl Default for SyncSftpCacheConfig {
    fn default() -> Self {
        Config::default().sync.sftp.cache
    }
}

/// SFTP synchronization engine settings.
#[derive(confique::Config, Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SyncSftpConfig {
    /// Abort synchronization if the number of files to sync exceeds this limit.
    #[config(default = 100, env = "BIWA_SYNC_SFTP_MAX_FILES_TO_SYNC")]
    #[schemars(default = "crate::config::types::schema_defaults::max_files_to_sync")]
    pub max_files_to_sync: usize,
    /// Strategy for enforcing file permissions on uploaded files.
    #[config(default = "recreate", env = "BIWA_SYNC_SFTP_PERMISSIONS")]
    #[schemars(default)]
    pub permissions: SftpPermissions,
    /// Sync state cache settings.
    #[config(nested)]
    #[schemars(default)]
    pub cache: SyncSftpCacheConfig,
}

impl Default for SyncSftpConfig {
    fn default() -> Self {
        Config::default().sync.sftp
    }
}

/// Synchronization settings.
#[derive(confique::Config, Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SyncConfig {
    /// Automatically synchronize the project before running remote commands.
    #[config(default = true, env = "BIWA_SYNC_AUTO")]
    #[schemars(default = "crate::config::types::schema_defaults::sync_auto")]
    pub auto: bool,
    /// Base directory to start the synchronization from. If not specified, uses the nearest Git root by default, falling back to the current directory.
    #[config(env = "BIWA_SYNC_ROOT")]
    pub sync_root: Option<PathBuf>,
    /// Use the nearest Git root as the default sync root when `sync_root` is not set.
    #[config(default = true, env = "BIWA_SYNC_DEFAULT_TO_GIT_ROOT")]
    #[schemars(default = "crate::config::types::schema_defaults::sync_default_to_git_root")]
    pub default_to_git_root: bool,
    /// Remote directory to sync the project to.
    #[config(default = "~/.cache/biwa/projects", env = "BIWA_SYNC_REMOTE_ROOT")]
    #[schemars(default = "crate::config::types::schema_defaults::sync_remote_root")]
    pub remote_root: PathBuf,
    /// Files and directories to exclude during synchronization using globset patterns.
    #[config(default = ["**/.git/**", "**/target/**", "**/node_modules/**"])]
    #[schemars(default = "crate::config::types::schema_defaults::sync_exclude")]
    pub exclude: Vec<String>,
    /// The synchronization engine to use.
    #[config(default = "sftp", env = "BIWA_SYNC_ENGINE")]
    #[schemars(default)]
    pub engine: SyncEngine,
    /// SFTP engine specific configuration.
    #[config(nested)]
    #[schemars(default)]
    pub sftp: SyncSftpConfig,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Config::default().sync
    }
}

/// Environment settings.
#[derive(confique::Config, Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EnvConfig {
    /// Environment variables to send to the remote process.
    ///
    /// Supports exact names and values such as
    /// `vars = ["NODE_ENV", "API_KEY=secret"]`, wildcard rules such as
    /// `vars = ["NODE_*", "!*PATH"]`, and `[env.vars]` table forms.
    #[config(default = [])]
    #[schemars(default)]
    pub vars: EnvVars,
    /// Forwarding strategy for environment variables.
    #[config(default = "export", env = "BIWA_ENV_FORWARD_METHOD")]
    #[schemars(default)]
    pub forward_method: EnvForwardMethod,
}

impl Default for EnvConfig {
    fn default() -> Self {
        Config::default().env
    }
}

/// Hook settings loaded only from global configuration.
/// Project-local hook settings are ignored.
#[derive(confique::Config, Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HooksConfig {
    /// Local command to run before synchronization uploads files.
    /// Runs in the local sync root and aborts the operation when it fails.
    /// Split into arguments with shell word splitting; use `sh -c "..."` for shell features.
    pub pre_sync: Option<String>,
    /// Local command to run after a successful synchronization.
    /// Runs in the local sync root and aborts the operation when it fails.
    /// Split into arguments with shell word splitting; use `sh -c "..."` for shell features.
    pub post_sync: Option<String>,
}

impl Default for HooksConfig {
    fn default() -> Self {
        Config::default().hooks
    }
}

/// Strategy for running remote commands inside a mise-managed environment.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MiseMode {
    /// Prefix the remote command with `<bin> exec --`.
    #[default]
    Exec,
    /// Prefix the remote command with the literal `mise.command_prefix` value.
    Prefix,
}

/// mise integration settings for remote command execution.
///
/// This section selects the program that wraps every remote command, so it is
/// read only from global configuration or `BIWA_MISE_*` environment variables.
/// A project-local configuration file that sets any of these keys is rejected.
#[derive(confique::Config, Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MiseConfig {
    /// Run remote commands inside a mise-managed environment.
    ///
    /// Disabled by default, so remote execution is unchanged unless you opt in.
    #[config(default = false, env = "BIWA_MISE_ENABLED")]
    #[schemars(default)]
    pub enabled: bool,
    /// mise executable to use on the remote host.
    ///
    /// Must be a bare command name, an absolute path, or a `~`-relative path.
    #[config(default = "mise", env = "BIWA_MISE_BIN")]
    #[schemars(default = "crate::config::types::schema_defaults::mise_bin")]
    pub bin: String,
    /// Wrapping strategy for remote commands.
    ///
    /// `exec` prefixes the command with `<bin> exec --`. `prefix` requires
    /// `command_prefix` and uses it verbatim.
    #[config(default = "exec", env = "BIWA_MISE_MODE")]
    #[schemars(default)]
    pub mode: MiseMode,
    /// Optional mise environment name, forwarded to the remote command as `MISE_ENV`.
    #[config(env = "BIWA_MISE_ENV")]
    pub env: Option<String>,
    /// Literal shell prefix inserted before the remote command.
    ///
    /// This is an escape hatch (e.g. `"mise x --"`). When set, it replaces the
    /// prefix that `mode` would otherwise build. It is inserted verbatim without
    /// shell quoting.
    #[config(env = "BIWA_MISE_COMMAND_PREFIX")]
    pub command_prefix: Option<String>,
    /// Check that the configured wrapper exists on the remote host before running a command.
    ///
    /// The check follows the configuration: `bin` in `exec` mode, or the first
    /// word of `command_prefix` when a prefix is set.
    #[config(default = true, env = "BIWA_MISE_VERIFY")]
    #[schemars(default = "crate::config::types::schema_defaults::bool_true")]
    pub verify: bool,
}

impl MiseConfig {
    /// Returns the literal shell prefix to use, if one was configured.
    #[must_use]
    pub fn configured_command_prefix(&self) -> Option<&str> {
        self.command_prefix
            .as_deref()
            .map(str::trim)
            .filter(|prefix| !prefix.is_empty())
    }
}

impl Default for MiseConfig {
    fn default() -> Self {
        Config::default().mise
    }
}

/// Cleanup configuration for stale remote directories.
#[derive(confique::Config, Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CleanConfig {
    /// Hard age limit: directories older than this are always removed during auto-cleanup.
    /// Internally stored as the 0% quota threshold.
    /// Accepts strings like "30d", "12h", "45m", "60s", or "30" (= 30 minutes).
    #[config(default = "30d")]
    #[schemars(default)]
    pub max_age: HumanDuration,

    /// Enable automatic background cleanup after `run`/`sync`/`pull`.
    #[config(default = true, env = "BIWA_CLEAN_AUTO")]
    #[schemars(default = "crate::config::types::schema_defaults::clean_auto")]
    pub auto: bool,

    /// Quota-based cleanup thresholds.
    ///
    /// Keys are disk quota usage percentages (0-100), values are maximum directory ages.
    /// When quota usage exceeds a threshold percentage, directories older than the
    /// corresponding age are removed. The `max_age` value is merged as the 0% threshold.
    ///
    /// Example: `{ 80 = "5d" }` means clean dirs older than 5 days when quota ≥ 80%.
    #[config(default = {})]
    #[schemars(default)]
    #[schemars(schema_with = "schema_defaults::clean_quota_thresholds_schema")]
    pub quota_thresholds: BTreeMap<u8, HumanDuration>,
}

impl CleanConfig {
    /// Returns the effective quota thresholds with `max_age` merged as the 0% entry.
    #[must_use]
    pub fn effective_thresholds(&self) -> BTreeMap<u8, HumanDuration> {
        let mut thresholds = self.quota_thresholds.clone();
        // max_age always overwrites the 0% key.
        thresholds.insert(0, self.max_age.clone());
        thresholds
    }
}

impl Default for CleanConfig {
    fn default() -> Self {
        Config::default().clean
    }
}

/// Direct command shim settings.
#[derive(confique::Config, Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DirectConfig {
    /// Directory containing direct command shims. If unset, uses the platform data directory.
    #[config(env = "BIWA_DIRECT_BIN_DIR")]
    #[schemars(default, schema_with = "schema_defaults::direct_bin_dir_schema")]
    pub bin_dir: Option<PathBuf>,
    /// Exact command names and the `biwa run` options inserted before each command.
    #[config(default = {})]
    #[schemars(default, schema_with = "schema_defaults::direct_commands_schema")]
    pub commands: BTreeMap<String, Vec<String>>,
}

impl DirectConfig {
    /// Returns the direct command shim directory.
    #[must_use]
    pub fn resolved_bin_dir(&self) -> PathBuf {
        self.bin_dir.clone().unwrap_or_else(default_direct_bin_dir)
    }
}

impl Default for DirectConfig {
    fn default() -> Self {
        Config::default().direct
    }
}

/// Returns the default direct shim directory from the platform data directory.
#[must_use]
pub fn default_direct_bin_dir() -> PathBuf {
    default_data_dir().join("biwa/bin")
}

/// Returns the platform data directory, falling back to the conventional XDG path.
fn default_data_dir() -> PathBuf {
    dirs::data_dir()
        .or_else(|| {
            homedir::my_home()
                .ok()
                .flatten()
                .map(|home| home.join(".local/share"))
        })
        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use core::time::Duration;
    use pretty_assertions::assert_eq;
    use schemars::schema_for;

    /// Ensures the generated JSON schema marks fields with defaults as optional (no required).
    #[test]
    fn schema_defaulted_fields_optional() {
        let schema = schema_for!(Config);
        let value = serde_json::to_value(&schema).expect("schema serializes to JSON");
        // Root Config: no required keys (partial configs allowed).
        let root_required = value.get("required").and_then(|v| v.as_array());
        assert!(
            root_required.is_none_or(Vec::is_empty),
            "root schema must not require any keys; got required = {root_required:?}"
        );
        // SshConfig: fields with defaults (e.g. host) must not be in required.
        let defs = value
            .get("$defs")
            .and_then(|v| v.as_object())
            .expect("schema has $defs");
        let ssh = defs
            .get("SshConfig")
            .and_then(|v| v.as_object())
            .expect("SshConfig in $defs");
        let required = ssh.get("required").and_then(|v| v.as_array());
        if let Some(r) = required {
            assert!(
                !r.iter().any(|v| v.as_str() == Some("host")),
                "SshConfig.required must not contain 'host'; required = {r:?}"
            );
        }
        let direct_required = defs
            .get("DirectConfig")
            .and_then(|v| v.get("required"))
            .and_then(|v| v.as_array());
        assert!(
            direct_required.is_none_or(Vec::is_empty),
            "DirectConfig must not require optional/defaulted keys; got required = {direct_required:?}"
        );
    }

    #[test]
    fn direct_schema_matches_runtime_name_and_path_validation() {
        let schema = serde_json::to_value(schema_for!(Config)).expect("schema serializes to JSON");
        assert_eq!(
            schema.pointer("/$defs/DirectConfig/properties/bin_dir/minLength"),
            Some(&serde_json::json!(1))
        );
        assert_eq!(
            schema.pointer("/$defs/DirectConfig/properties/commands/propertyNames/allOf/0/pattern"),
            Some(&serde_json::json!("^[A-Za-z0-9._+][A-Za-z0-9._+-]*$"))
        );
        assert_eq!(
            schema
                .pointer("/$defs/DirectConfig/properties/commands/propertyNames/allOf/1/not/enum"),
            Some(&serde_json::json!([".", "..", "biwa", "biwa.exe"]))
        );
        assert_eq!(
            schema.pointer(
                "/$defs/DirectConfig/properties/commands/propertyNames/allOf/2/not/pattern"
            ),
            Some(&serde_json::json!("^\\.biwa-"))
        );
    }

    #[test]
    fn umask_deserialize_string_octal() {
        let u: Umask = serde_json::from_str(r#""077""#).unwrap();
        assert_eq!(u.as_u32(), 0o77);
        assert_eq!(u.to_string(), "077");
        let u: Umask = serde_json::from_str(r#""022""#).unwrap();
        assert_eq!(u.as_u32(), 0o22);
        assert_eq!(u.to_string(), "022");
    }

    #[test]
    fn umask_serialize_string() {
        let u: Umask = serde_json::from_str(r#""022""#).unwrap();
        let s = serde_json::to_string(&u).unwrap();
        assert_eq!(s, r#""022""#);
    }

    #[test]
    fn umask_invalid_string_rejected() {
        let r: Result<Umask, _> = serde_json::from_str(r#""09""#);
        let _: serde_json::Error = r.unwrap_err();
        let r: Result<Umask, _> = serde_json::from_str(r#""not-a-number""#);
        let _: serde_json::Error = r.unwrap_err();
    }

    #[test]
    fn umask_out_of_range_rejected() {
        let r: Result<Umask, _> = serde_json::from_str(r#""1000""#);
        let _: serde_json::Error = r.unwrap_err();
    }

    #[test]
    fn effective_thresholds_merge_max_age_as_the_zero_percent_entry() {
        let mut clean = Config::default().clean;
        clean.max_age = Duration::from_hours(24).into();
        clean.quota_thresholds = BTreeMap::from([
            (0, Duration::from_hours(999).into()),
            (80, Duration::from_hours(120).into()),
        ]);

        let thresholds = clean.effective_thresholds();
        // An explicit 0% entry must lose to `max_age`, which owns that slot.
        assert_eq!(
            thresholds.get(&0).map(HumanDuration::as_duration),
            Some(Duration::from_hours(24))
        );
        assert_eq!(
            thresholds.get(&80).map(HumanDuration::as_duration),
            Some(Duration::from_hours(120))
        );
    }

    #[test]
    fn ssh_enum_values_match_their_configuration_spellings() {
        assert_eq!(AuthMode::PublicKey.as_str(), "public-key");
        assert_eq!(AuthMode::Password.as_str(), "password");
        assert_eq!(HostKeyChecking::Strict.as_str(), "strict");
        assert_eq!(HostKeyChecking::AcceptNew.as_str(), "accept-new");
        assert_eq!(HostKeyChecking::Insecure.as_str(), "insecure");
    }
}
