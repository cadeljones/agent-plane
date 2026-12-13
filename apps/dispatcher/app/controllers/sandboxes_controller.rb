class SandboxesController < ActionController::API
  MAX_BODY_BYTES = OperatorJws::MAX_TOKEN_BYTES + 128

  before_action :authenticate_operator
  before_action :load_launch_token, only: %i[create suspend archive]

  rescue_from BrokerClient::Unconfirmed do
    Rails.logger.warn("Broker did not confirm sandbox request")
    render_error("broker_unconfirmed", 502)
  end

  rescue_from OperatorJws::Invalid do
    render_error("launch_not_authorized", 403)
  end

  rescue_from BrokerClient::RequestRejected do |error|
    render_error(error.message, error.status)
  end

  def create
    launch = SandboxLaunch.new(@launch_token, configuration)
    operation = operations.find_by(operation_id: launch.operation_id)
    unless operation
      raise OperatorJws::Invalid unless launch.fresh?

      placement = configuration.launch_bindings.slice(*SandboxOperation::PLACEMENT_BINDINGS)
      if launch.resume_from && !operations.confirmed.exists?(placement.merge(sandbox_id: launch.resume_from, session_id: launch.session_id))
        raise OperatorJws::Invalid
      end

      operation = operations.create_or_find_by!(operation_id: launch.operation_id) do |record|
        record.assign_attributes(placement.merge(launch_digest: launch.digest, session_id: launch.session_id, resume_from: launch.resume_from))
      end
    end
    return render_error("operation_conflict", 409) unless operation.launch_digest == launch.digest

    result = broker.launch(@launch_token)
    operation.record_result!(result)
    render json: result
  end

  def show
    operation = find_sandbox
    return render_error("unknown_sandbox", 404) unless operation

    result = broker.show(operation.sandbox_id)
    operation.record_result!(result)
    render json: result.merge(operation.workspace_metadata)
  end

  def suspend
    lifecycle("suspend")
  end

  def archive
    lifecycle("archive")
  end

  def index
    render json: {sandboxes: operations.confirmed.order(:id).map(&:snapshot)}
  end

  private

  def load_launch_token
    return render_error("invalid_request", 400) unless request.media_type == "application/json" && request.query_string.empty?

    bytes = request.body.read(MAX_BODY_BYTES + 1)
    return render_error("invalid_request", 400) if !bytes || bytes.bytesize > MAX_BODY_BYTES

    body = JSON.parse(bytes, allow_duplicate_key: false, max_nesting: 4)
    unless body.is_a?(Hash) && body.keys == ["launch"] && body["launch"].is_a?(String)
      return render_error("invalid_request", 400)
    end

    @launch_token = body.fetch("launch")
  rescue JSON::ParserError
    render_error("invalid_request", 400)
  end

  def lifecycle(action)
    operation = find_sandbox
    return render_error("unknown_sandbox", 404) unless operation

    SandboxLifecycle.verify!(@launch_token, configuration.operator_public_key, action: action, operation: operation)
    result = broker.lifecycle(action, operation.sandbox_id, @launch_token)
    operation.record_result!(result)
    render json: result
  end

  def find_sandbox
    operations.confirmed.find_by(sandbox_id: request.path_parameters.fetch(:id))
  end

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
