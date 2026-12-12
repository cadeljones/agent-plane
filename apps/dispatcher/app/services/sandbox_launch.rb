require "base64"
require "digest"
require "json"

class SandboxLaunch
  MAX_TOKEN_BYTES = 48 * 1024
  HEADER = {"alg" => "EdDSA", "typ" => "JWT"}.freeze
  CLAIMS = %w[aud command compartment cpus exp iat jti lease_seconds memory_mib policy_revision project repository].freeze
  SEGMENT = /\A[A-Za-z0-9_-]+\z/
  ID = /\A[0-9a-f]{32}\z/

  class Invalid < StandardError; end

  attr_reader :operation_id, :digest

  def initialize(token, configuration)
    raise Invalid if token.bytesize > MAX_TOKEN_BYTES
    segments = token.split(".", -1)
    raise Invalid unless segments.length == 3 && segments.all? { |segment| SEGMENT.match?(segment) }

    header, payload, signature = segments.map { |segment| Base64.urlsafe_decode64(segment) }
    raise Invalid unless signature.bytesize == 64 && configuration.operator_public_key.verify(nil, signature, segments.first(2).join("."))
    raise Invalid unless parse(header) == HEADER

    claims = parse(payload)
    raise Invalid unless claims.is_a?(Hash) && claims.keys.sort == CLAIMS && claims.slice(*configuration.launch_bindings.keys) == configuration.launch_bindings
    @operation_id, @issued_at, @expires_at = claims.values_at("jti", "iat", "exp")
    unless @operation_id.is_a?(String) && ID.match?(@operation_id) && @issued_at.is_a?(Integer) && @expires_at.is_a?(Integer) &&
        (1..300).cover?(@expires_at - @issued_at) && valid_request?(claims)
      raise Invalid
    end
    @digest = Digest::SHA256.hexdigest(token)
  rescue ArgumentError, JSON::ParserError, OpenSSL::PKey::PKeyError
    raise Invalid
  end

  def fresh?(now = Time.now.to_i)
    @issued_at <= now && now < @expires_at
  end

  private

  def parse(json)
    JSON.parse(json, allow_duplicate_key: false, max_nesting: 4)
  end

  def valid_request?(claims)
    command, cpus, memory, lifetime = claims.values_at("command", "cpus", "memory_mib", "lease_seconds")
    command.is_a?(String) && command.valid_encoding? && command.bytesize <= 4096 && command.present? && !command.include?("\0") &&
      integer_in?(cpus, 1..4) && integer_in?(memory, 256..4096) && integer_in?(lifetime, 1..3600)
  end

  def integer_in?(value, range)
    value.is_a?(Integer) && range.cover?(value)
  end
end
