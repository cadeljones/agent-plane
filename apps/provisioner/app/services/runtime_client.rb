require "httpx"
require "json"
require "logger"

class RuntimeClient
  Response = Data.define(:status, :body, :content_type)
  PATH = "http://localhost/v1/sandboxes"
  HARNESSES_PATH = "http://localhost/v1/harnesses"
  HARNESS_TRANSPORT = {
    debug: Logger.new(nil), body_threshold_size: Float::INFINITY, max_response_body_size: 4096,
    http1_class: HarnessResponseHttp1, decompress_response_body: false
  }.freeze

  def initialize(configuration)
    @configuration = configuration
  end

  def create(lease, sandbox_id:)
    request(:post, PATH, sandbox_id, json: {lease: lease})
  end

  def lifecycle(action, lease, sandbox_id:)
    request(:post, "#{PATH}/#{sandbox_id}/#{action}", sandbox_id, json: {lease: lease})
  end

  def show(sandbox_id)
    request(:get, "#{PATH}/#{sandbox_id}", sandbox_id)
  end

  def create_harness(lease, harness_id:)
    request(:post, HARNESSES_PATH, harness_id, harness: true, json: {lease: lease})
  end

  def show_harness(harness_id)
    request(:get, "#{HARNESSES_PATH}/#{harness_id}", harness_id, harness: true)
  end

  def suspend_harness(lease, harness_id:)
    request(:post, "#{HARNESSES_PATH}/#{harness_id}/suspend", harness_id, harness: true, json: {lease: lease})
  end

  private

  def request(method, url, placement_id, harness: false, **options)
    headers = {"Authorization" => @configuration.runtime_authorization, "Accept" => "application/json", "Connection" => "close"}
    headers["Accept-Encoding"] = "identity" if harness
    session = HTTPX.with(
      transport: "unix", addresses: [@configuration.runtime_socket],
      debug_level: 1, debug_redact: true, timeout: {connect_timeout: 2, total_request_timeout: 30},
      headers: headers,
      **(harness ? HARNESS_TRANSPORT : {})
    )
    upstream = session.request(method, url, **options)
    return failure(:runtime_unavailable) if upstream.is_a?(HTTPX::ErrorResponse)

    if upstream.status == 200
      body = upstream.to_s
      return harness_success(body, placement_id) if harness
      return failure(:invalid_runtime_response) unless valid_sandbox_success?(body, placement_id, output: method == :get)

      Response.new(200, body, "application/json")
    elsif (400..599).cover?(upstream.status)
      return Response.new(upstream.status, JSON.generate(error: :runtime_rejected), "application/json") if harness

      content_type = upstream.headers["content-type"].to_s.split(";", 2).first
      Response.new(upstream.status, upstream.to_s, (content_type == "application/json") ? content_type : "text/plain")
    else
      failure(:invalid_runtime_response)
    end
  ensure
    upstream&.close
    session&.close
  end

  def failure(error)
    Rails.logger.warn("Host runtime request failed: #{error}")
    Response.new(502, JSON.generate(error: error), "application/json")
  end

  def harness_success(body, harness_id)
    result = JSON.parse(body, allow_duplicate_key: false)
    unless result.is_a?(Hash) && result.keys.sort == %w[harness_id status] &&
        result["harness_id"] == harness_id && %w[starting running suspended exited].include?(result["status"])
      return failure(:invalid_runtime_response)
    end

    Response.new(200, JSON.generate(harness_id: harness_id, status: result.fetch("status")), "application/json")
  rescue JSON::ParserError
    failure(:invalid_runtime_response)
  end

  def valid_sandbox_success?(body, sandbox_id, output:)
    result = JSON.parse(body, allow_duplicate_key: false)
    return false unless result.is_a?(Hash) && result["sandbox_id"] == sandbox_id && %w[starting running suspended archived exited].include?(result["status"])
    return true unless output && result["status"] == "exited"

    result["exit_code"].is_a?(Integer) && result["stdout"].is_a?(String) && result["stderr"].is_a?(String)
  rescue JSON::ParserError
    false
  end
end
