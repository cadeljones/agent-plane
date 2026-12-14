require "digest"

class HostedLaunch
  CLAIMS = %w[aud compartment exp harness iat interface jti lease_seconds model_id policy_revision project repository resume_from sandbox_id session_id].freeze
  DEMAND_CLAIMS = (CLAIMS + %w[workspace_seconds]).sort.freeze
  SUSPEND_CLAIMS = %w[aud compartment exp iat policy_revision project repository session_id sub].freeze
  INTERFACES = {
    "pi" => %w[tui rpc].freeze,
    "claude" => %w[tui stream-json].freeze,
    "codex" => %w[tui rpc stream-json].freeze,
    "agy" => %w[tui rpc stream-json].freeze
  }.freeze
  HARNESSES = INTERFACES.keys.freeze
  MODEL_ID = %r{\A[a-zA-Z0-9][a-zA-Z0-9_.:/-]{0,199}\z}
  PLACEMENT_FIELDS = %w[harness interface model_id sandbox_id resume_from session_id workspace_seconds].freeze

  attr_reader :operation_id, :digest, :placement

  def initialize(token, configuration)
    claims = OperatorJws.verify_session!(token, configuration, "ap-host+jwt", CLAIMS, 300, alternate_keys: DEMAND_CLAIMS)
    @operation_id, @issued_at, @expires_at = claims.values_at("jti", "iat", "exp")
    harness, interface, model, seconds = claims.values_at("harness", "interface", "model_id", "lease_seconds")
    unless INTERFACES[harness]&.include?(interface) && model.is_a?(String) && MODEL_ID.match?(model) && OperatorJws.id?(operation_id) &&
        claims.values_at("resume_from", "sandbox_id").all? { |value| value.nil? || OperatorJws.id?(value) } &&
        seconds.is_a?(Integer) && seconds.between?(1, 3600)
      raise OperatorJws::Invalid
    end

    if claims.key?("workspace_seconds")
      duration = claims.fetch("workspace_seconds")
      raise OperatorJws::Invalid unless claims["sandbox_id"].nil? && duration.is_a?(Integer) && duration.between?(1, 3600)
    end

    @placement = claims.slice(*PLACEMENT_FIELDS)
    @digest = Digest::SHA256.hexdigest(token)
  end

  def fresh?(now = Time.now.to_i)
    @issued_at <= now && now < @expires_at
  end

  def self.verify_suspend!(token, configuration, placement, now: Time.now.to_i)
    claims = OperatorJws.verify_session!(token, configuration, "ap-host-suspend+jwt", SUSPEND_CLAIMS, 60)
    unless claims.values_at("session_id", "sub") == [placement.session_id, placement.harness_id] &&
        claims["iat"] <= now && now < claims["exp"]
      raise OperatorJws::Invalid
    end
  end
end
