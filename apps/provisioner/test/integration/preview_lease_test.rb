require "test_helper"
require_relative "../support/preview_lease_fixture"

class PreviewLeaseTest < ActiveSupport::TestCase
  include SignedLeaseFixture
  include PreviewLeaseFixture

  setup do
    @configuration = configure("/tmp/unused.sock")
  end

  test "accepts the inclusive port, scope byte length and compact lease size bounds" do
    low = preview_claims.merge("port" => 1024, "project" => "x")
    high = preview_claims.merge("port" => 65_535, "compartment" => "\u00E9" * 128)
    assert_equal low, verify(sign_preview(low))
    assert_equal high, verify(sign_preview(high))
    payload = JSON.generate(low).ljust(6039)
    at_limit = sign_preview(payload)
    over_limit = sign_preview(payload + " ")
    assert_equal 8191, at_limit.bytesize
    assert_equal 8193, over_limit.bytesize
    assert_equal low, verify(at_limit)
    assert_raises(PreviewLease::Invalid) { verify(over_limit) }
  end

  test "requires exact claims with the pinned host, canonical IDs, UTF-8 scopes and operator audience" do
    valid = preview_claims
    valid.each_key { |key| assert_raises(PreviewLease::Invalid, key) { verify(sign_preview(valid.except(key))) } }
    assert_raises(PreviewLease::Invalid) { verify(sign_preview(valid.merge("workspace_id" => SANDBOX_ID))) }

    invalid = {
      "aud" => ["another-host", [RUNTIME_ID]], "jti" => ["A" * 32, 1], "sub" => ["1" * 31],
      "session_id" => [nil, "_" * 32], "project" => ["", "\u00A0", "\u00E9" * 129],
      "compartment" => [nil, "\n", "c" * 257], "audience" => ["public", ["operator"]],
      "port" => [1023, 65_536, "3000", 3000.0]
    }
    invalid.each do |claim, values|
      values.each do |value|
        assert_raises(PreviewLease::Invalid, claim) { verify(sign_preview(valid.merge(claim => value))) }
      end
    end
    malformed_utf8 = JSON.generate(valid).sub('"owner/repo"', "\"\xFF\"")
    assert_raises(PreviewLease::Invalid) { verify(sign_preview(malformed_utf8)) }
  end

  test "rejects wrong signatures, grant types, extra header fields and duplicate claims" do
    payload = preview_claims
    [nil, sign(payload), sign_preview(key: OpenSSL::PKey.generate_key("ED25519")),
      sign_preview(payload, header: PREVIEW_HEADER.merge(kid: "extra")),
      sign_preview(payload, header: '{"alg":"none","alg":"EdDSA","typ":"ap-preview+jwt"}'),
      sign_preview(JSON.generate(payload).sub("{", '{"port":1024,'))].each do |lease|
      assert_raises(PreviewLease::Invalid) { verify(lease) }
    end
  end

  test "checks the integer issuance and expiry window through the exclusive deadline" do
    freeze_time
    now = Time.now.to_i
    start = preview_claims(now).merge("exp" => now + 3600)
    assert_equal start, verify(sign_preview(start))
    [{"exp" => now + 3601}, {"exp" => now}, {"iat" => now + 3}, {"iat" => now.to_f}, {"exp" => "#{now + 10}"}].each do |changes|
      assert_raises(PreviewLease::Invalid) { verify(sign_preview(start.merge(changes))) }
    end
    travel_to(Time.at(now + 3600))
    assert_raises(PreviewLease::Invalid) { verify(sign_preview(start)) }
  end

  private

  def verify(lease)
    PreviewLease.verify(lease, @configuration)
  end
end
