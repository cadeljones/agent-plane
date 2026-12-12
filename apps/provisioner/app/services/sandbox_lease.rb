require "base64"
require "json"

class SandboxLease
  Invalid = Class.new(StandardError)
  ID = /\A[0-9a-f]{32}\z/
  REPOSITORY = /\A[A-Za-z0-9-]{1,39}\/[A-Za-z0-9_.-]{1,100}\z/
  COMPACT_JWS = /\A[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\z/
  HEADER = {"alg" => "EdDSA", "typ" => "JWT"}.freeze
  CLAIMS = %w[aud command cpus exp iat jti memory_mib repository sub].freeze
  MAX_ISSUANCE_WAIT = 2

  def self.verify(compact, configuration)
    raise Invalid unless compact.is_a?(String) && COMPACT_JWS.match?(compact)

    header, payload, signature = compact.split(".")
    signature_bytes = decode(signature)
    raise Invalid unless signature_bytes.bytesize == 64 &&
      configuration.lease_public_key.verify(nil, signature_bytes, "#{header}.#{payload}")
    raise Invalid unless JSON.parse(decode(header), allow_duplicate_key: false) == HEADER

    claims = JSON.parse(decode(payload), allow_duplicate_key: false)
    raise Invalid unless claims.is_a?(Hash) && claims.keys.sort == CLAIMS
    raise Invalid unless claims["aud"] == configuration.runtime_id
    raise Invalid unless %w[jti sub].all? { |key| claims[key].is_a?(String) && ID.match?(claims[key]) }
    raise Invalid unless claims["repository"].is_a?(String) && REPOSITORY.match?(claims["repository"]) &&
      !%w[. ..].include?(claims["repository"].split("/").last)
    raise Invalid unless claims["command"].is_a?(String) && claims["command"].present? && claims["command"].bytesize <= 32_768 && !claims["command"].include?("\0")
    raise Invalid unless integer_between?(claims["cpus"], 1, 4) && integer_between?(claims["memory_mib"], 256, 4096)

    issued_at, expires_at = claims.values_at("iat", "exp")
    raise Invalid unless issued_at.is_a?(Integer) && expires_at.is_a?(Integer) && (1..3600).cover?(expires_at - issued_at)

    wait = issued_at - Time.now.to_r
    raise Invalid if wait > MAX_ISSUANCE_WAIT

    sleep(wait) if wait.positive?
    check_window!(claims)
    claims
  rescue JSON::ParserError, ArgumentError, OpenSSL::PKey::PKeyError
    raise Invalid, cause: nil
  end

  def self.check_window!(claims)
    now = Time.now.to_i
    raise Invalid unless claims.fetch("iat") <= now && now < claims.fetch("exp")
  end

  def self.decode(segment)
    bytes = Base64.urlsafe_decode64(segment)
    raise Invalid unless Base64.urlsafe_encode64(bytes, padding: false) == segment

    bytes
  end

  def self.integer_between?(value, min, max)
    value.is_a?(Integer) && (min..max).cover?(value)
  end

  private_class_method :decode, :integer_between?
end
