require "test_helper"

class SandboxNetworkPolicyTest < ActiveSupport::TestCase
  include SignedLeaseFixture

  setup do
    @configuration = configure("/tmp/unused.sock")
  end

  test "accepts valid none, public, and allowlist+private network policies across all lease types" do
    valid_policies = [
      {
        "mode" => "none",
        "allow_hosts" => [],
        "allow_patterns" => [],
        "allow_private" => [],
        "deny_cidrs" => []
      },
      {
        "mode" => "public",
        "allow_hosts" => [],
        "allow_patterns" => [],
        "allow_private" => [],
        "deny_cidrs" => []
      },
      {
        "mode" => "public",
        "allow_hosts" => [],
        "allow_patterns" => [],
        "allow_private" => ["100.69.122.10/32"],
        "deny_cidrs" => ["10.0.0.0/8", "fd00::/8"]
      },
      {
        "mode" => "allowlist",
        "allow_hosts" => ["deb.debian.org", "registry.npmjs.org"],
        "allow_patterns" => ["*.rubygems.org"],
        "allow_private" => ["100.69.122.10/32", "fc00::/7"],
        "deny_cidrs" => ["192.168.0.0/16"]
      }
    ]

    scope = {"project" => "owner/repo", "compartment" => "lab"}
    workspace = {
      "id" => SANDBOX_ID,
      "session_id" => "a" * 32,
      "token_sha256" => "e" * 64,
      "resume_from" => nil
    }.merge(scope)

    base_payloads = [
      claims,
      claims.merge("snapshot" => scope.merge("build" => false)),
      claims.except("command").merge("snapshot" => scope.merge("build" => true)),
      claims.except("command").merge("workspace" => workspace)
    ]

    base_payloads.each do |base|
      valid_policies.each do |policy|
        payload = base.merge("network" => policy)
        verified = SandboxLease.verify(sign(payload), @configuration)
        assert_equal policy, verified["network"]
      end
    end
  end

  test "rejects invalid, loopback, unspecified, link-local, and cloud metadata network claims fail-closed" do
    base_policy = {
      "mode" => "allowlist",
      "allow_hosts" => [],
      "allow_patterns" => [],
      "allow_private" => [],
      "deny_cidrs" => []
    }

    invalid_networks = [
      nil,
      "public",
      [],
      {},
      base_policy.except("deny_cidrs"),
      base_policy.merge("extra" => true),
      base_policy.merge("mode" => "all"),
      base_policy.merge("mode" => "none", "allow_hosts" => ["deb.debian.org"]),
      base_policy.merge("mode" => "none", "allow_patterns" => ["*.rubygems.org"]),
      base_policy.merge("mode" => "none", "allow_private" => ["100.69.122.10/32"]),
      base_policy.merge("mode" => "public", "allow_hosts" => ["deb.debian.org"]),
      base_policy.merge("mode" => "public", "allow_patterns" => ["*.rubygems.org"]),
      base_policy.merge("allow_hosts" => ["DEB.DEBIAN.ORG"]),
      base_policy.merge("allow_hosts" => ["https://deb.debian.org"]),
      base_policy.merge("allow_hosts" => ["deb.debian.org:443"]),
      base_policy.merge("allow_hosts" => ["deb.debian.org/path"]),
      base_policy.merge("allow_hosts" => ["*.rubygems.org"]),
      base_policy.merge("allow_hosts" => ["127.0.0.1"]),
      base_policy.merge("allow_hosts" => ["a" * 254]),
      base_policy.merge("allow_patterns" => ["*"]),
      base_policy.merge("allow_patterns" => ["*.org"]),
      base_policy.merge("allow_patterns" => ["foo.*.org"]),
      base_policy.merge("allow_patterns" => ["*.RUBYGEMS.ORG"]),
      base_policy.merge("allow_private" => ["127.0.0.1/32"]),
      base_policy.merge("allow_private" => ["127.0.0.0/8"]),
      base_policy.merge("allow_private" => ["::1/128"]),
      base_policy.merge("allow_private" => ["0.0.0.0/8"]),
      base_policy.merge("allow_private" => ["0.0.0.0/0"]),
      base_policy.merge("allow_private" => ["::/128"]),
      base_policy.merge("allow_private" => ["::/0"]),
      base_policy.merge("allow_private" => ["169.254.169.254/32"]),
      base_policy.merge("allow_private" => ["169.254.0.0/16"]),
      base_policy.merge("allow_private" => ["fe80::1/128"]),
      base_policy.merge("allow_private" => ["::ffff:127.0.0.1/128"]),
      base_policy.merge("allow_private" => ["::ffff:169.254.169.254/128"]),
      base_policy.merge("allow_private" => ["100.69.122.10"]),
      base_policy.merge("allow_private" => ["100.69.122.10/33"]),
      base_policy.merge("deny_cidrs" => ["10.0.0.1"]),
      base_policy.merge("deny_cidrs" => ["not-a-cidr/24"]),
      base_policy.merge("allow_hosts" => "deb.debian.org")
    ]

    invalid_networks.each do |bad_network|
      payload = claims.merge("network" => bad_network)
      assert_raises(SandboxLease::Invalid, "expected #{bad_network.inspect} to be rejected") do
        SandboxLease.verify(sign(payload), @configuration)
      end
    end
  end
end
