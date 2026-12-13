class PreviewsController < OperatorController
  REQUEST = %w[aud audience compartment exp iat jti lease_seconds policy_revision port project repository session_id sub].freeze
  REVOKE = %w[aud compartment exp iat policy_revision project repository session_id sub].freeze

  before_action :load_launch_token

  rescue_from BrokerClient::Unconfirmed do
    render_error("broker_unconfirmed", 502)
  end

  rescue_from PreviewOperation::Conflict do
    render_error("operation_conflict", 409)
  end

  def create
    claims = OperatorJws.verify_session!(@launch_token, configuration, "ap-preview-request+jwt", REQUEST, 60)
    port, duration = claims.values_at("port", "lease_seconds")
    unless OperatorJws.id?(claims["sub"]) && OperatorJws.id?(claims["jti"]) && port.is_a?(Integer) && port.between?(1024, 65535) &&
        duration.is_a?(Integer) && duration.between?(1, 3600) && claims["audience"] == "operator"
      raise OperatorJws::Invalid
    end
    workspace = workspaces(claims).find_by(sandbox_id: claims["sub"], status: "running")
    raise OperatorJws::Invalid unless workspace
    operation = PreviewOperation.reserve!(workspace, claims, @launch_token)
    render json: operation.confirm!(broker.preview(@launch_token), duration, claims.fetch("exp"))
  end

  def revoke
    claims = OperatorJws.verify_session!(@launch_token, configuration, "ap-preview-revoke+jwt", REVOKE, 60)
    now = Time.now.to_i
    raise OperatorJws::Invalid unless claims["iat"] <= now && now < claims["exp"]
    id = request.path_parameters.fetch(:id)
    raise OperatorJws::Invalid unless id == claims["sub"]
    operation = PreviewOperation.find_by(preview_id: id, sandbox_operation: workspaces(claims))
    raise OperatorJws::Invalid unless operation
    render json: operation.confirm_revoked!(broker.preview(@launch_token, revoke_id: id))
  end

  private

  def workspaces(claims)
    SandboxOperation.confirmed.where(owner: @owner, broker_id: configuration.broker_id, session_id: claims["session_id"])
      .where(configuration.launch_bindings.except("aud"))
  end
end
