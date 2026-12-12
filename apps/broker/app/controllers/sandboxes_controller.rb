class SandboxesController < ActionController::API
  MAX_BODY_BYTES = CompactJws::MAX_LAUNCH_BYTES + 128

  def create
    response.headers["Cache-Control"] = "no-store"
    settings = BrokerSettings.current
    unless authenticated?(settings)
      response.headers["WWW-Authenticate"] = "Bearer"
      return refuse("unauthorized", 401)
    end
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

  private

  def authenticated?(settings)
    candidate = /\ABearer (\S+)\z/i.match(request.authorization.to_s)&.[](1)
    candidate && ActiveSupport::SecurityUtils.secure_compare(settings.dispatcher_token, candidate)
  end

  def refuse(error, status)
    Rails.logger.info("sandbox launch refused error=#{error}")
    render json: {error: error}, status: status
  end
end
