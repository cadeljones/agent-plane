class SandboxesController < ActionController::API
  MAX_BODY_BYTES = SandboxLaunch::MAX_TOKEN_BYTES + 128

  before_action :authenticate_operator

  rescue_from BrokerClient::Unconfirmed do
    Rails.logger.warn("Broker did not confirm sandbox request")
    render_error("broker_unconfirmed", 502)
  end

  def create
    return render_error("invalid_request", 400) unless request.media_type == "application/json" && request.query_string.empty?

    bytes = request.body.read(MAX_BODY_BYTES + 1)
    return render_error("invalid_request", 400) if !bytes || bytes.bytesize > MAX_BODY_BYTES

    body = JSON.parse(bytes, allow_duplicate_key: false, max_nesting: 4)
    unless body.is_a?(Hash) && body.keys == ["launch"] && body["launch"].is_a?(String)
      return render_error("invalid_request", 400)
    end

    token = body.fetch("launch")
    launch = SandboxLaunch.new(token, configuration)
    operation = operations.find_by(operation_id: launch.operation_id)
    unless operation
      raise SandboxLaunch::Invalid unless launch.fresh?

      operation = operations.create_or_find_by!(operation_id: launch.operation_id) do |record|
        record.launch_digest = launch.digest
        record.assign_attributes(configuration.launch_bindings.except("aud"))
      end
    end
    return render_error("operation_conflict", 409) unless operation.launch_digest == launch.digest

    result = broker.launch(token)
    operation.record_result!(result)
    render json: result
  rescue JSON::ParserError
    render_error("invalid_request", 400)
  rescue SandboxLaunch::Invalid
    render_error("launch_not_authorized", 403)
  rescue BrokerClient::LaunchRejected => error
    render_error(error.message, error.status)
  end

  def show
    operation = operations.confirmed.find_by(sandbox_id: request.path_parameters.fetch(:id))
    return render_error("unknown_sandbox", 404) unless operation

    result = broker.show(operation.sandbox_id)
    operation.record_result!(result)
    render json: result
  end

  def index
    render json: {sandboxes: operations.confirmed.order(:id).map(&:snapshot)}
  end

  private

  def authenticate_operator
    response.headers["Cache-Control"] = "no-store"
    @owner = configuration.authenticate(request.authorization)
    return if @owner

    response.headers["WWW-Authenticate"] = "Bearer"
    render_error("unauthorized", 401)
  end

  def operations
    SandboxOperation.where(owner: @owner, broker_id: configuration.broker_id)
  end

  def configuration
    Rails.application.config.x.dispatcher
  end

  def broker
    BrokerClient.new(configuration)
  end

  def render_error(error, status)
    render json: {error: error}, status: status
  end
end
