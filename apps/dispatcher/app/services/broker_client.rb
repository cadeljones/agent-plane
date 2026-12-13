require "httpx"
require "json"

class BrokerClient
  MAX_REPLY_BYTES = 4 * 1024 * 1024
  COMMAND_STATUSES = %w[running exited expired].freeze
  WORKSPACE_STATUSES = %w[starting running suspended archived exited expired].freeze
  LIFECYCLE_STATUSES = {
    "suspend" => %w[starting running suspended],
    "archive" => %w[archived]
  }.freeze
  POST_ERRORS = {
    400 => %w[invalid_request],
    401 => %w[unauthorized],
    403 => %w[launch_not_authorized],
    409 => %w[operation_conflict capacity_exhausted],
    502 => %w[provisioner_unconfirmed]
  }.freeze

  class Unconfirmed < StandardError; end

  class RequestRejected < StandardError
    attr_reader :status

    def initialize(error, status)
      super(error)
      @status = status
    end
  end

  def initialize(configuration)
    @uri = configuration.broker_uri
    @token = configuration.broker_token
    @socket = configuration.broker_socket
  end

  def launch(token, workspace:)
    post_launch(@uri, token, placement_statuses(workspace))
  end

  def lifecycle(action, sandbox_id, token)
    result = post_launch("#{@uri}/#{sandbox_id}/#{action}", token, LIFECYCLE_STATUSES.fetch(action))
    raise Unconfirmed unless result["sandbox_id"] == sandbox_id

    result
  end

  def show(sandbox_id, workspace:)
    status, body = exchange(:get, "#{@uri}/#{sandbox_id}")
    raise Unconfirmed unless status == 200 && body["sandbox_id"] == sandbox_id

    result = sandbox_result(body, placement_statuses(workspace))
    if result["status"] == "exited"
      exit_code, stdout, stderr = body.values_at("exit_code", "stdout", "stderr")
      raise Unconfirmed unless exit_code.is_a?(Integer) && stdout.is_a?(String) && stderr.is_a?(String)

      result.merge!("exit_code" => exit_code, "stdout" => stdout, "stderr" => stderr)
    end
    result
  end

  private

  def placement_statuses(workspace)
    workspace ? WORKSPACE_STATUSES : COMMAND_STATUSES
  end

  def post_launch(uri, token, allowed_statuses)
    status, body = exchange(:post, uri, json: {launch: token})
    error = body["error"]
    raise RequestRejected.new(error, status) if POST_ERRORS.fetch(status, []).include?(error)
    raise Unconfirmed unless status == 200

    sandbox_result(body, allowed_statuses)
  end

  def sandbox_result(body, allowed_statuses)
    sandbox_id, status = body.values_at("sandbox_id", "status")
    raise Unconfirmed unless sandbox_id.is_a?(String) && OperatorJws::ID.match?(sandbox_id) && allowed_statuses.include?(status)

    body.slice("sandbox_id", "status")
  end

  def exchange(method, uri, **options)
    transport = @socket ? {transport: "unix", addresses: [@socket]} : {}
    session = HTTPX.plugin(:stream).with(
      **transport, debug_level: 1, debug_redact: true, decompress_response_body: false,
      timeout: {connect_timeout: 3, total_request_timeout: 25},
      headers: {"Authorization" => "Bearer #{@token}", "Accept" => "application/json", "Accept-Encoding" => "identity", "Connection" => "close"}
    )
    stream = session.request(method, uri, stream: true, **options)
    bytes = +"".b
    begin
      stream.each do |chunk|
        raise Unconfirmed if bytes.bytesize + chunk.bytesize > MAX_REPLY_BYTES
        bytes << chunk
      end
      response = stream.request.response
    rescue HTTPX::HTTPError => error
      response = error.response
    end
    raise Unconfirmed unless bytes.force_encoding(Encoding::UTF_8).valid_encoding?
    body = JSON.parse(bytes, allow_duplicate_key: false, max_nesting: 4)
    raise Unconfirmed unless body.is_a?(Hash)

    [response.status, body]
  rescue HTTPX::Error, SocketError, SystemCallError, IOError, OpenSSL::SSL::SSLError, JSON::ParserError
    raise Unconfirmed
  ensure
    response&.close
    session&.close
  end
end
