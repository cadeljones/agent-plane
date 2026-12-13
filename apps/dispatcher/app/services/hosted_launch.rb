require "digest"

class HostedLaunch
  CLAIMS = %w[aud compartment exp harness iat interface jti lease_seconds model_id policy_revision project repository resume_from sandbox_id session_id].freeze
  SUSPEND_CLAIMS = %w[aud compartment exp iat policy_revision project repository session_id sub].freeze
  INTERFACES = {"pi" => %w[tui rpc], "claude" => %w[tui stream-json]}.freeze
  MODEL_ID = %r{\A[a-zA-Z0-9][a-zA-Z0-9_.:/-]{0,199}\z}
  PLACEMENT_FIELDS = %w[harness interface model_id sandbox_id resume_from session_id].freeze

  attr_reader :operation_id, :digest, :placement

  def initialize(token, configuration)
    claims = self.class.verify!(token, configuration, "ap-host+jwt", CLAIMS, 300)
    @operation_id, @issued_at, @expires_at = claims.values_at("jti", "iat", "exp")
    harness, interface, model, seconds = claims.values_at("harness", "interface", "model_id", "lease_seconds")
    unless INTERFACES[harness]&.include?(interface) && model.is_a?(String) && MODEL_ID.match?(model) && self.class.id?(operation_id) &&
        claims.values_at("resume_from", "sandbox_id").all? { |value| value.nil? || self.class.id?(value) } &&
        seconds.is_a?(Integer) && seconds.between?(1, 3600)
      raise OperatorJws::Invalid
    end

    @placement = claims.slice(*PLACEMENT_FIELDS)
    @digest = Digest::SHA256.hexdigest(token)
  end

  def fresh?(now = Time.now.to_i)
    @issued_at <= now && now < @expires_at
  end

  def self.verify_suspend!(token, configuration, placement, now: Time.now.to_i)
    claims = verify!(token, configuration, "ap-host-suspend+jwt", SUSPEND_CLAIMS, 60)
    unless claims.values_at("session_id", "sub") == [placement.session_id, placement.harness_id] &&
        claims["iat"] <= now && now < claims["exp"]
      raise OperatorJws::Invalid
    end
  end

  def self.verify!(token, configuration, type, keys, window)
    claims = OperatorJws.verify(token, configuration.operator_public_key, type: type)
    bindings = configuration.launch_bindings
    unless claims.keys.sort == keys && claims.slice(*bindings.keys) == bindings && id?(claims["session_id"]) &&
        OperatorJws.valid_window?(claims["iat"], claims["exp"], max_seconds: window)
      raise OperatorJws::Invalid
    end
    claims
  end

  def self.id?(value)
    value.is_a?(String) && OperatorJws::ID.match?(value)
  end
end
