class Ember < Formula
  desc "Local LLM prompt-cache proxy"
  homepage "https://github.com/ayoubzulfiqar/ember"
  head "https://github.com/ayoubzulfiqar/ember.git", branch: "main"
  license "MIT"

  depends_on "rust" => :build

  def install
    system "cargo", "install", "--locked", "--path", ".", "--root", prefix
  end

  test do
    assert_match "ember", shell_output("#{bin}/ember --version")
  end
end
