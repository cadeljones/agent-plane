require "base64"
require "json"

module OperatorJws
  MAX_TOKEN_BYTES = 48 * 1024
  ID = /\A[0-9a-f]{32}\z/
  SEGMENT = /\A[A-Za-z0-9_-]+\z/

  class Invalid < StandardError; end

  def self.verify(token, key, type:, allow_comments: true)
    raise Invalid if token.bytesize > MAX_TOKEN_BYTES

    segments = token.split(".", -1)
    raise Invalid unless segments.length == 3 && segments.all? { |segment| SEGMENT.match?(segment) }

    header, payload, signature = segments.map { |segment| Base64.urlsafe_decode64(segment) }
    raise Invalid unless signature.bytesize == 64 && key.verify(nil, signature, segments.first(2).join("."))
    raise Invalid unless parse(header, allow_comments: allow_comments) == {"alg" => "EdDSA", "typ" => type}

    claims = parse(payload, allow_comments: allow_comments)
    raise Invalid unless claims.is_a?(Hash)

    claims
  rescue ArgumentError, JSON::ParserError, OpenSSL::PKey::PKeyError
    raise Invalid
  end

  def self.verify_session!(token, configuration, type, keys, window, alternate_keys: nil, optional_keys: [])
    claims = verify(token, configuration.operator_public_key, type: type)
    bindings = configuration.launch_bindings
    claim_keys = (claims.keys - optional_keys).sort
    unless (claim_keys == keys || claim_keys == alternate_keys) &&
        id?(claims["session_id"]) &&
        valid_window?(claims["iat"], claims["exp"], max_seconds: window)
      raise Invalid
    end
    if configuration.catalog
      unless claims["aud"] == bindings.fetch("aud") &&
          configuration.catalog.current_revision?(claims["policy_revision"])
        raise Invalid
      end
    else
      raise Invalid unless claims.slice(*bindings.keys) == bindings
    end
    claims
  end

  def self.id?(value)
    value.is_a?(String) && ID.match?(value)
  end

  def self.valid_window?(issued_at, expires_at, max_seconds:)
    issued_at.is_a?(Integer) && expires_at.is_a?(Integer) && (1..max_seconds).cover?(expires_at - issued_at)
  end

  def self.parse(json, allow_comments:)
    JSON.parse(json, allow_comments: allow_comments, allow_duplicate_key: false, max_nesting: 4)
  end
  private_class_method :parse
end
