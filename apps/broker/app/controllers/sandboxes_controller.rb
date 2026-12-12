class SandboxesController < ActionController::API
  MAX_BODY_BYTES = CompactJws::MAX_LAUNCH_BYTES + 128

  before_action :authenticate_dispatcher

  def create
    settings = BrokerSettings.current
    return refuse("invalid_request", 400) unless request.media_type == "application/json" && request.query_string.empty?

    body = request.body.read(MAX_BODY_BYTES + 1)
    return refuse("invalid_request", 400) if body.nil? || body.bytesize > MAX_BODY_BYTES
    payload = CompactJws.parse_json(body)
    return refuse("invalid_request", 400) unless payload.is_a?(Hash) && payload.keys == ["launch"] && payload["launch"].is_a?(String)

    lease = SandboxLaunch.new(settings).call(payload.fetch("launch"))
    Rails.logger.info("sandbox launch operation_id=#{lease.operation_id} status=#{lease.status}")
    render json: {sandbox_id: lease.sandbox_id, status: lease.status}
  rescue JSON::ParserError
    refuse("invalid_request", 400)
  rescue LaunchAuthorization::Invalid
    refuse("launch_not_authorized", 403)
  rescue SandboxLaunch::CapacityExhausted
    refuse("capacity_exhausted", 409)
  rescue SandboxLaunch::OperationConflict
    refuse("operation_conflict", 409)
  rescue ProvisionerClient::Unconfirmed
    refuse("provisioner_unconfirmed", 502)
  end

  def show
    settings = BrokerSettings.current
    lease = SandboxLease.find_by(sandbox_id: request.path_parameters.fetch(:id),
      project: settings.project, compartment: settings.compartment,
      policy_revision: settings.policy_revision, repository: settings.repository)
    return refuse("unknown_sandbox", 404) unless lease
    return refuse("provisioner_unconfirmed", 502) unless lease.placed_on?(settings)

    result = ProvisionerClient.new(settings).inspect_sandbox(lease)
    if result.fetch("status") == "exited"
      SandboxLease.where(operation_id: lease.operation_id, status: %w[reserved running])
        .update_all(status: "exited", signed_lease: nil, updated_at: Time.now)
    elsif lease.expires_at <= Time.now.to_i || lease.status == "expired"
      result = {"sandbox_id" => lease.sandbox_id, "status" => "expired"}
    end
    render json: result
  rescue ProvisionerClient::Unconfirmed
    refuse("provisioner_unconfirmed", 502)
  end

  private

  def authenticate_dispatcher
    response.headers["Cache-Control"] = "no-store"
    return if authenticated?(BrokerSettings.current)

    response.headers["WWW-Authenticate"] = "Bearer"
    refuse("unauthorized", 401)
  end

  def authenticated?(settings)
    candidate = /\ABearer (\S+)\z/i.match(request.authorization.to_s)&.[](1)
    candidate && ActiveSupport::SecurityUtils.secure_compare(settings.dispatcher_token, candidate)
  end

  def refuse(error, status)
    Rails.logger.info("sandbox launch refused error=#{error}")
    render json: {error: error}, status: status
  end
end
