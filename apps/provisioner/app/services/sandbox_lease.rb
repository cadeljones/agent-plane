require "base64"
require "json"

class SandboxLease
  Invalid = Class.new(StandardError)
  ID = /\A[0-9a-f]{32}\z/
  REPOSITORY = /\A[A-Za-z0-9-]{1,39}\/[A-Za-z0-9_.-]{1,100}\z/
  COMPACT_JWS = /\A[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\z/
  COMMAND = %w[aud command cpus exp iat jti memory_mib repository sub].freeze
  WORKSPACE = %w[aud cpus exp iat jti memory_mib repository sub workspace].freeze
  BINDINGS = %w[compartment id project resume_from session_id token_sha256].freeze
  MAX_ISSUANCE_WAIT = 2

  def self.decode_grant(compact, configuration, type)
    raise Invalid unless compact.is_a?(String) && compact.bytesize <= 65_524 && COMPACT_JWS.match?(compact)

    header, payload, signature = compact.split(".")
    signature_bytes = decode(signature)
    raise Invalid unless signature_bytes.bytesize == 64 &&
      configuration.lease_public_key.verify(nil, signature_bytes, "#{header}.#{payload}")
    raise Invalid unless JSON.parse(decode(header), allow_duplicate_key: false) == {"alg" => "EdDSA", "typ" => type}

    claims = JSON.parse(decode(payload), allow_duplicate_key: false)
    raise Invalid unless claims.is_a?(Hash) && claims["aud"] == configuration.runtime_id

    claims
  rescue JSON::ParserError, ArgumentError, OpenSSL::PKey::PKeyError
    raise Invalid, cause: nil
  end

  def self.verify_lifecycle(compact, configuration, action, sandbox_id)
    raise Invalid unless %w[suspend archive].include?(action)

    claims = decode_grant(compact, configuration, "ap-#{action}+jwt")
    raise Invalid unless claims.keys.sort == %w[aud exp iat sub] && claims["sub"] == sandbox_id

    verify_window(claims, 60)
  end

  def self.verify(compact, configuration)
    claims = decode_grant(compact, configuration, "JWT")
    case claims.keys.sort
    when COMMAND
      command = claims.fetch("command")
      raise Invalid unless command.is_a?(String) && command.present? && command.bytesize <= 32_768 && !command.include?("\0")
    when WORKSPACE
      verify_workspace(claims.fetch("workspace"), claims.fetch("sub"))
    else
      raise Invalid
    end
    raise Invalid unless %w[jti sub].all? { |key| claims[key].is_a?(String) && ID.match?(claims[key]) }
    raise Invalid unless claims["repository"].is_a?(String) && REPOSITORY.match?(claims["repository"]) &&
      !%w[. ..].include?(claims["repository"].split("/").last)
    raise Invalid unless integer_between?(claims["cpus"], 1, 4) && integer_between?(claims["memory_mib"], 256, 4096)

    verify_window(claims, 3600)
  end

  def self.verify_workspace(space, placement)
    raise Invalid unless space.is_a?(Hash) && space.keys.sort == BINDINGS
    raise Invalid unless %w[id session_id].all? { |key| space[key].is_a?(String) && ID.match?(space[key]) }
    raise Invalid unless %w[project compartment].all? { |key| space[key].is_a?(String) && space[key].present? && space[key].bytesize <= 256 }
    raise Invalid unless space["token_sha256"].is_a?(String) && /\A[0-9a-f]{64}\z/.match?(space["token_sha256"])

    previous = space["resume_from"]
    if previous.nil?
      raise Invalid unless space["id"] == placement
    else
      raise Invalid unless previous.is_a?(String) && ID.match?(previous) && previous != placement && space["id"] != placement
    end
  end

  def self.verify_window(claims, lifetime)
    issued_at, expires_at = claims.values_at("iat", "exp")
    raise Invalid unless issued_at.is_a?(Integer) && expires_at.is_a?(Integer) && (1..lifetime).cover?(expires_at - issued_at)

    wait = issued_at - Time.now.to_r
    raise Invalid if wait > MAX_ISSUANCE_WAIT

    sleep(wait) if wait.positive?
    check_window!(claims)
    claims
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

  private_class_method :decode, :integer_between?, :decode_grant, :verify_workspace, :verify_window
end
