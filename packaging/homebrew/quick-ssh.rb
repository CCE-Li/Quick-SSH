# typed: false
# frozen_string_literal: true

# Homebrew Formula for Quick-SSH (Rust native binary)
#
# 使用方法:
#   brew tap CCE-Li/quick-ssh
#   brew install quick-ssh
#
# 或直接:
#   brew install CCE-Li/quick-ssh/quick-ssh
#
# 更新步骤:
#   1. 更新 version 到新版本号
#   2. 从 GitHub Release 获取 .tar.gz 的 SHA256
#   3. 更新 sha256 值

class QuickSsh < Formula
  desc "🚀 Quick-SSH - Docker-style SSH connection manager with TUI (Rust native binary)"
  homepage "https://github.com/CCE-Li/Quick-SSH"
  license "MIT"
  version "2.0.5"

  depends_on :macos

  on_macos do
    if Hardware::CPU.intel?
      url "https://github.com/CCE-Li/Quick-SSH/releases/download/v2.0.5/qssh-x86_64-macos.tar.gz"
      sha256 "261ead49c351b25ab8d25ff88eca1a71dca7f1774dbfbb7ee3d0b1d9be2e4798"
    elsif Hardware::CPU.arm?
      url "https://github.com/CCE-Li/Quick-SSH/releases/download/v2.0.5/qssh-aarch64-macos.tar.gz"
      sha256 "d0edf40fd57e460d465a9cf3c2b1d95073c6bdc8571ef8e24ae3bf952e05d960"
    end
  end

  def install
    bin.install "qssh"
    bin.install "qssh-uploader"
  end

  test do
    assert_match "qssh", shell_output("#{bin}/qssh --version")
  end
end
