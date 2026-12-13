class SandboxLifecycle
  CLAIMS = %w[aud compartment exp iat policy_revision project repository session_id sub].freeze
  CANCEL_CLAIMS = %w[aud compartment exp iat policy_revision project repository sub].freeze

  def self.verify_cancel!(token, configuration, operation, now: Time.now.to_i)
    claims = OperatorJws.verify(token, configuration.operator_public_key, type: "ap-cancel+jwt", allow_comments: false)
    issued_at, expires_at = claims.values_at("iat", "exp")
    bindings = configuration.launch_bindings.merge("sub" => operation.sandbox_id)
    placement = bindings.slice(*SandboxOperation::PLACEMENT_BINDINGS)
    unless !operation.workspace? && !operation.snapshot_build? && operation.slice(*placement.keys) == placement &&
        claims.keys.sort == CANCEL_CLAIMS && claims.slice(*bindings.keys) == bindings &&
        OperatorJws.valid_window?(issued_at, expires_at, max_seconds: 60) && issued_at <= now && now < expires_at
      raise OperatorJws::Invalid
    end
  end

  def self.verify!(token, key, action:, operation:, now: Time.now.to_i)
    claims = OperatorJws.verify(token, key, type: "ap-#{action}+jwt")
    issued_at, expires_at = claims.values_at("iat", "exp")
    bindings = operation.slice(*SandboxOperation::PLACEMENT_BINDINGS, "session_id").merge(
      "aud" => operation.broker_id, "sub" => operation.sandbox_id
    )
    unless operation.session_id && claims.keys.sort == CLAIMS && claims.slice(*bindings.keys) == bindings &&
        OperatorJws.valid_window?(issued_at, expires_at, max_seconds: 60) && issued_at <= now && now < expires_at
      raise OperatorJws::Invalid
    end
  end
end
