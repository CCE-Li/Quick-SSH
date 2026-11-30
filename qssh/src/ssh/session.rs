use std::path::PathBuf;

use crate::config::types::{self, HostBlock, SshConfig};

// ── SSH 连接目标（已解析） ───────────────────────────────

#[derive(Debug, Clone)]
pub struct SshTarget {
    pub alias: String,
    pub hostname: String,
    pub user: Option<String>,
    pub port: u16,
    pub identity_file: Option<PathBuf>,
}

impl SshTarget {
    /// 从 HostBlock 构建
    pub fn from_host(host: &HostBlock) -> Self {
        Self {
            alias: host.alias.clone(),
            hostname: host.hostname().unwrap_or(&host.alias).to_string(),
            user: host.user().map(|s| s.to_string()),
            port: host.port(),
            identity_file: host.identity_file().cloned(),
        }
    }

    /// 从 user@hostname 字符串解析
    pub fn from_user_at_host(input: &str, port: u16) -> Self {
        let (user, hostname) = if let Some((u, h)) = input.split_once('@') {
            (Some(u.to_string()), h.to_string())
        } else {
            (None, input.to_string())
        };

        Self {
            alias: hostname.clone(),
            hostname,
            user,
            port,
            identity_file: None,
        }
    }

    /// 构建 SSH 命令行参数
    pub fn build_ssh_args(&self) -> Vec<String> {
        let mut args = Vec::new();

        if let Some(ref user) = self.user {
            args.push("-l".into());
            args.push(user.clone());
        }

        if self.port != 22 {
            args.push("-p".into());
            args.push(self.port.to_string());
        }

        if let Some(ref key) = self.identity_file {
            let key_str = key.display().to_string();
            let expanded = shellexpand::full(&key_str)
                .map(|c| c.to_string())
                .unwrap_or(key_str);
            args.push("-i".into());
            args.push(expanded);
        }

        // 禁用 SSH 连接复用检测，确保每次都建立新连接
        args.push("-o".into());
        args.push("ControlMaster=no".into());

        // 首次连接（known_hosts 里还没有该主机）时自动接受并记录主机密钥，
        // 即 TOFU，不再弹出 "Are you sure you want to continue connecting" 确认。
        //
        // 原因：一旦启用 AskPass（SSH_ASKPASS_REQUIRE=force，见
        // `ssh/spawn.rs::configure_askpass`），OpenSSH 会把这条主机密钥确认也交给
        // AskPass 助手，而助手只回答密码类提示、对其它提示直接报错退出，
        // ssh 会把它的失败当成「用户拒绝」，于是首次连接必然得到
        // "Host key verification failed."。
        //
        // accept-new 只放宽「未知主机」，已记录过的密钥仍严格校验：
        // 密钥变更时会照常告警并拒绝连接，不会被静默接受。
        args.push("-o".into());
        args.push("StrictHostKeyChecking=accept-new".into());

        args.push(self.hostname.clone());
        args
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::SshTarget;

    fn sample_target() -> SshTarget {
        SshTarget::from_user_at_host("root@example.com", 2222)
    }

    #[test]
    fn host_key_checking_is_tofu_but_still_enforced() {
        let args = sample_target().build_ssh_args();
        assert!(
            args.windows(2)
                .any(|w| w[0] == "-o" && w[1] == "StrictHostKeyChecking=accept-new"),
            "首次连接应自动记录主机密钥，否则 AskPass 会吞掉确认提示: {args:?}"
        );
        assert!(
            !args.iter().any(|a| a == "StrictHostKeyChecking=no"),
            "不应完全跳过主机密钥校验: {args:?}"
        );
    }

    #[test]
    fn hostname_is_last_argument() {
        // build_ssh_args_with_pty() 依赖主机名是最后一个非 '-' 参数来插入 -tt
        let args = sample_target().build_ssh_args();
        assert_eq!(args.last().map(String::as_str), Some("example.com"));
    }

    #[test]
    fn keeps_port_key_and_user() {
        let mut target = sample_target();
        target.identity_file = Some(PathBuf::from("~/.ssh/id_ed25519"));
        let args = target.build_ssh_args();
        assert!(args.windows(2).any(|w| w[0] == "-l" && w[1] == "root"));
        assert!(args.windows(2).any(|w| w[0] == "-p" && w[1] == "2222"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-i" && w[1].ends_with("id_ed25519")));
    }
}

/// 解析连接目标：优先作为别名查找，否则视为 user@host
pub fn resolve_target(config: &SshConfig, input: &str) -> SshTarget {
    if let Some(host) = types::find_host(config, input) {
        SshTarget::from_host(host)
    } else {
        SshTarget::from_user_at_host(input, 22)
    }
}
