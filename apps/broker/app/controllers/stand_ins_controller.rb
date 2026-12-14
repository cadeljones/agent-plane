class StandInsController < ActionController::API
  MAX_BODY_BYTES = 32_768
  CREATE_KEYS = %w[sandbox_id compartment env_var connection_name repository ttl_seconds].freeze
  EGRESS_KEYS = %w[repository].freeze

  before_action :set_no_store
  before_action :authenticate_dispatcher, only: %i[create revoke]
  before_action :authenticate_stand_in, only: %i[egress]

  def create
    payload = read_json
    return unless payload

    return refuse("invalid_request", 400) unless (payload.keys - CREATE_KEYS).empty?

    compartment = payload.key?("compartment") ? payload["compartment"] : @settings.compartment
    return refuse("invalid_request", 400) unless compartment.is_a?(String)
    return refuse("compartment_not_authorized", 403) unless compartment == @settings.compartment

    %w[sandbox_id env_var connection_name].each do |field|
      return refuse("invalid_request", 400) unless payload[field].is_a?(String)
    end
    if payload.key?("repository") && !payload["repository"].nil? && !payload["repository"].is_a?(String)
      return refuse("invalid_request", 400)
    end
    if payload.key?("ttl_seconds") && !payload["ttl_seconds"].nil? && !payload["ttl_seconds"].is_a?(Integer)
      return refuse("invalid_request", 400)
    end

    stand_in, raw_token = StandIn.issue!(
      sandbox_id: payload["sandbox_id"],
      compartment: compartment,
      env_var: payload["env_var"],
      connection_name: payload["connection_name"],
      repository: payload["repository"],
      ttl_seconds: payload["ttl_seconds"],
      max_ttl_seconds: @settings.max_lease_seconds
    )

    Rails.logger.info(
      "stand_in issued sandbox_id=#{stand_in.sandbox_id} env_var=#{stand_in.env_var} connection=#{stand_in.connection_name} compartment=#{stand_in.compartment}"
    )
    render json: stand_in.to_api_hash.merge("token" => raw_token), status: :created
  rescue Connection::NotFound
    refuse("connection_unavailable", 404)
  rescue ActiveRecord::RecordInvalid
    refuse("invalid_stand_in", 422)
  end

  def egress
    payload = read_json(allow_empty: true)
    return unless payload

    return refuse("invalid_request", 400) unless (payload.keys - EGRESS_KEYS).empty?
    if payload.key?("repository") && !payload["repository"].nil? && !payload["repository"].is_a?(String)
      return refuse("invalid_request", 400)
    end

    unless @stand_in.repository_allowed?(payload["repository"])
      return refuse("repository_not_authorized", 403)
    end

    connection = @stand_in.resolve_connection!

    Rails.logger.info(
      "stand_in egress authorized sandbox_id=#{@stand_in.sandbox_id} env_var=#{@stand_in.env_var} connection=#{connection.name} service=#{connection.service} compartment=#{@stand_in.compartment}"
    )
    render json: {
      authorized: true,
      sandbox_id: @stand_in.sandbox_id,
      compartment: @stand_in.compartment,
      env_var: @stand_in.env_var,
      repository: @stand_in.repository,
      connection: {
        name: connection.name,
        kind: connection.kind,
        service: connection.service,
        secret_configured: connection.secret_digest.present?
      }
    }
  rescue Connection::NotFound
    refuse("connection_unavailable", 403)
  end

  def revoke
    return refuse("invalid_request", 400) unless request.query_string.empty?

    sandbox_id = request.path_parameters.fetch(:sandbox_id)
    revoked_count = StandIn.revoke_sandbox!(sandbox_id: sandbox_id, compartment: @settings.compartment)

    Rails.logger.info("stand_ins revoked sandbox_id=#{sandbox_id} compartment=#{@settings.compartment} count=#{revoked_count}")
    render json: {
      sandbox_id: sandbox_id,
      compartment: @settings.compartment,
      status: "revoked",
      revoked_count: revoked_count
    }
  end

  private

  def set_no_store
    response.headers["Cache-Control"] = "no-store"
    @settings = BrokerSettings.current
  end

  def authenticate_dispatcher
    candidate = bearer_token
    return if candidate && ActiveSupport::SecurityUtils.secure_compare(@settings.dispatcher_token, candidate)

    response.headers["WWW-Authenticate"] = "Bearer"
    refuse("unauthorized", 401)
  end

  def authenticate_stand_in
    candidate = bearer_token
    stand_in = StandIn.authenticate(candidate)
    unless stand_in && stand_in.compartment == @settings.compartment
      response.headers["WWW-Authenticate"] = "Bearer"
      return refuse("unauthorized", 401)
    end

    if stand_in.revoked?
      response.headers["WWW-Authenticate"] = "Bearer"
      return refuse("stand_in_revoked", 401)
    end

    if stand_in.expired?
      response.headers["WWW-Authenticate"] = "Bearer"
      return refuse("stand_in_expired", 401)
    end

    @stand_in = stand_in
  end

  def bearer_token
    /\ABearer (\S+)\z/i.match(request.authorization.to_s)&.[](1)
  end

  def read_json(allow_empty: false)
    unless request.query_string.empty?
      refuse("invalid_request", 400)
      return nil
    end

    body = request.body.read(MAX_BODY_BYTES + 1)
    if allow_empty && (body.nil? || body.empty?)
      return {}
    end

    unless request.media_type == "application/json"
      refuse("invalid_request", 400)
      return nil
    end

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
    Rails.logger.info("stand_in request refused error=#{error}")
    render json: {error: error}, status: status
  end
end
