class InferenceController < ActionController::API
  before_action :authenticate_gateway

  rescue_from InferenceCall::Forbidden do
    refuse("inference_not_authorized", 403)
  end

  rescue_from InferenceCall::Exhausted do
    refuse("session_budget_exhausted", 429)
  end

  rescue_from JSON::ParserError do
    refuse("invalid_request", 400)
  end

  def exchange
    data = read_json(4096)
    @harness = data["harness_id"] if data["harness_id"].is_a?(String) && LaunchAuthorization::OPERATION_ID.match?(data["harness_id"])
    render json: InferenceCall.exchange!(@settings, data)
  end

  def chat
    forward("chat/completions")
  end

  def messages
    forward("messages")
  end

  private

  def authenticate_gateway
    response.headers["Cache-Control"] = "no-store"
    @settings = BrokerSettings.current
    candidate = /\ABearer (\S+)\z/i.match(request.authorization.to_s)&.[](1)
    return if candidate && @settings.gateway_token && ActiveSupport::SecurityUtils.secure_compare(candidate, @settings.gateway_token)

    refuse("unauthorized", 401)
  end

  def read_json(limit)
    raise JSON::ParserError unless request.media_type == "application/json" && request.query_string.empty?
    bytes = request.body.read(limit + 1)
    raise JSON::ParserError if !bytes || bytes.bytesize > limit
    data = JSON.parse(bytes, allow_duplicate_key: false, max_nesting: 64)
    raise JSON::ParserError unless data.is_a?(Hash)
    data
  end

  def forward(route)
    data = read_json(8 * 1024 * 1024)
    raise JSON::ParserError unless data["model"].is_a?(String) && data["stream"] == true && data["messages"].is_a?(Array)
    upstream = InferenceStream.reserve(@settings, route, request.headers["X-Agent-Plane-Ticket"], data.fetch("model"))
    return refuse("inference_busy", 503) unless upstream
    @harness = upstream.harness_id
    unless upstream.open(data)
      return refuse("inference_unavailable", 502)
    end

    response.headers["Content-Type"] = "text/event-stream"
    response.headers["Last-Modified"] = Time.now.httpdate
    self.response_body = upstream
    handed_off = true
  ensure
    upstream&.close unless handed_off
  end

  def refuse(error, status)
    Rails.logger.warn("inference refused harness_id=#{@harness || "unknown"} error=#{error}")
    render json: {error: error}, status: status
  end
end
