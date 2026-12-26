class Ember < Formula
  desc "Keep your LLM prompt cache warm — and your token bill predictable"
  homepage "https://github.com/ember-proxy/ember"
  version "1.0.0"
  license "MIT"

  on_macos do
    on_arm do
      url "https://github.com/ember-proxy/ember/releases/download/v#{version}/ember-aarch64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_SHA256_MACOS_ARM64"
    end
    on_intel do
      url "https://github.com/ember-proxy/ember/releases/download/v#{version}/ember-x86_64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_SHA256_MACOS_AMD64"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/ember-proxy/ember/releases/download/v#{version}/ember-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "REPLACE_WITH_SHA256_LINUX_ARM64"
    end
    on_intel do
      url "https://github.com/ember-proxy/ember/releases/download/v#{version}/ember-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "REPLACE_WITH_SHA256_LINUX_AMD64"
    end
  end

  def install
    bin.install "ember"
  end

  test do
    assert_match "ember", shell_output("#{bin}/ember --version")
  end
end
