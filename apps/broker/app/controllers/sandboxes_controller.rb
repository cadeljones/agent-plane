class SandboxesController < ActionController::API
  MAX_BODY_BYTES = CompactJws::MAX_LAUNCH_BYTES + 128

  before_action :authenticate_dispatcher

  before_action :load_launch, except: :show
  before_action :load_sandbox, except: :create

  rescue_from LaunchAuthorization::Invalid do
    refuse("launch_not_authorized", 403)
  end

  rescue_from SandboxLaunch::CapacityExhausted do
    refuse("capacity_exhausted", 409)
  end

  rescue_from SandboxLaunch::OperationConflict do
    refuse("operation_conflict", 409)
  end

  rescue_from ProvisionerClient::Unconfirmed do
    refuse("provisioner_unconfirmed", 502)
  end

  def create
    lease = SandboxLaunch.new(BrokerSettings.current).call(@launch)
    report(lease, "launch")
  end

  def lifecycle
    operation = request.path_parameters.fetch(:operation)
    lease = WorkspaceOperation.new(BrokerSettings.current).call(@launch, @lease, operation)
    report(lease, operation)
  end

  def show
    result = @lease.inspect_placement!(BrokerSettings.current)
    result.delete("workspace_ready")
    if @lease.status == "expired"
      render json: {sandbox_id: @lease.sandbox_id, status: "expired"}
    elsif result["status"] == "suspended" && @lease.status == "archiving"
      render json: result
    else
      raise ProvisionerClient::Unconfirmed unless result["status"] == @lease.status
      render json: result
    end
  end

  private

  def report(lease, operation)
    Rails.logger.info("sandbox #{operation} operation_id=#{lease.operation_id} session_id=#{lease.session_id} status=#{lease.status}")
    raise ProvisionerClient::Unconfirmed if lease.status == "archiving"
    render json: {sandbox_id: lease.sandbox_id, status: lease.status}
  end

  def load_launch
    return refuse("invalid_request", 400) unless request.media_type == "application/json" && request.query_string.empty?

    body = request.body.read(MAX_BODY_BYTES + 1)
    return refuse("invalid_request", 400) if body.nil? || body.bytesize > MAX_BODY_BYTES
    payload = CompactJws.parse_json(body)
    return refuse("invalid_request", 400) unless payload.is_a?(Hash) && payload.keys == ["launch"] && payload["launch"].is_a?(String)
    @launch = payload.fetch("launch")
  rescue JSON::ParserError
    refuse("invalid_request", 400)
  end

  def load_sandbox
    settings = BrokerSettings.current
    @lease = SandboxLease.authorized(settings).find_by(sandbox_id: request.path_parameters.fetch(:id))
    return refuse("unknown_sandbox", 404) unless @lease
    raise ProvisionerClient::Unconfirmed unless @lease.placed_on?(settings)
  end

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
