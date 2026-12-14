class PoliciesController < ActionController::API
  MAX_BODY_BYTES = 65_536
  EVALUATE_KEYS = %w[grants use reservations].freeze

  before_action :authenticate_dispatcher

  def evaluate
    payload = read_json
    return unless payload

    return refuse("invalid_request", 400) unless (payload.keys - EVALUATE_KEYS).empty?
    return refuse("invalid_request", 400) unless payload["grants"].is_a?(Hash) && payload["use"].is_a?(Hash)
    if payload.key?("reservations") && !payload["reservations"].nil? && !payload["reservations"].is_a?(Hash)
      return refuse("invalid_request", 400)
    end

    policy = GrantPolicy.new(payload["grants"])
    result = policy.evaluate(payload["use"], reservations: payload["reservations"])
    Rails.logger.info(
      "policy evaluated capability=#{payload["use"]["capability"]} classification=#{result["classification"]} decision=#{result["decision"]}"
    )
    render json: result
  rescue GrantPolicy::InvalidPolicy => e
    refuse(e.error_code, 422)
  rescue ArgumentError
    refuse("invalid_request", 400)
  end

  private

  def authenticate_dispatcher
    response.headers["Cache-Control"] = "no-store"
    @settings = BrokerSettings.current
    candidate = /\ABearer (\S+)\z/i.match(request.authorization.to_s)&.[](1)
    return if candidate && ActiveSupport::SecurityUtils.secure_compare(@settings.dispatcher_token, candidate)

    response.headers["WWW-Authenticate"] = "Bearer"
    refuse("unauthorized", 401)
  end

  def read_json
    unless request.media_type == "application/json" && request.query_string.empty?
      refuse("invalid_request", 400)
      return nil
    end

    body = request.body.read(MAX_BODY_BYTES + 1)
    if body.nil? || body.bytesize > MAX_BODY_BYTES
      refuse("invalid_request", 400)
      return nil
    end

    data = JSON.parse(body, allow_duplicate_key: false, max_nesting: 16)
    unless data.is_a?(Hash)
      refuse("invalid_request", 400)
      return nil
    end
    data
  rescue JSON::ParserError
    refuse("invalid_request", 400)
    nil
  end

  def refuse(error, status)
    Rails.logger.info("policy request refused error=#{error}")
    render json: {error: error}, status: status
  end
end
