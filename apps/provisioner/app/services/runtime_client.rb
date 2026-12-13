require "httpx"
require "json"
require "logger"

class RuntimeClient
  Response = Data.define(:status, :body, :content_type)
  PATH = "http://localhost/v1/sandboxes"
  HARNESSES_PATH = "http://localhost/v1/harnesses"
  PREVIEWS_PATH = "http://localhost/v1/previews"
  BOUNDED_TRANSPORT = {
    debug: Logger.new(nil), body_threshold_size: Float::INFINITY, max_response_body_size: 4096,
    http1_class: BoundedResponseHttp1, decompress_response_body: false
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

  def cancel(lease, sandbox_id:)
    request(:post, "#{PATH}/#{sandbox_id}/cancel", sandbox_id, kind: :cancel, json: {lease: lease})
  end

  def show(sandbox_id)
    request(:get, "#{PATH}/#{sandbox_id}", sandbox_id)
  end

  def create_harness(lease, harness_id:)
    request(:post, HARNESSES_PATH, harness_id, kind: :harness, json: {lease: lease})
  end

  def show_harness(harness_id)
    request(:get, "#{HARNESSES_PATH}/#{harness_id}", harness_id, kind: :harness)
  end

  def suspend_harness(lease, harness_id:)
    request(:post, "#{HARNESSES_PATH}/#{harness_id}/suspend", harness_id, kind: :harness, json: {lease: lease})
  end

  def connect_preview(body, preview_id:)
    request(:post, PREVIEWS_PATH, preview_id, kind: :preview, body: body)
  end

  private

  def request(method, url, resource_id, kind: :sandbox, **options)
    bounded = kind != :sandbox
    headers = {"Authorization" => @configuration.runtime_authorization, "Accept" => "application/json", "Connection" => "close"}
    headers["Accept-Encoding"] = "identity" if bounded
    headers["Content-Type"] = "application/json" if kind == :preview
    session = HTTPX.with(
      transport: "unix", addresses: [@configuration.runtime_socket],
      debug_level: 1, debug_redact: true, timeout: {connect_timeout: 2, total_request_timeout: 30},
      headers: headers,
      **(bounded ? BOUNDED_TRANSPORT : {})
    )
    upstream = session.request(method, url, **options)
    return failure(:runtime_unavailable) if upstream.is_a?(HTTPX::ErrorResponse)

    if upstream.status == 200
      body = upstream.to_s
      return harness_success(body, resource_id) if kind == :harness
      return preview_success(body, resource_id) if kind == :preview
      return cancel_success(body, resource_id) if kind == :cancel
      return failure(:invalid_runtime_response) unless valid_sandbox_success?(body, resource_id, output: method == :get)

      Response.new(200, body, "application/json")
    elsif (400..599).cover?(upstream.status)
      return Response.new(upstream.status, JSON.generate(error: :runtime_rejected), "application/json") if bounded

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

  def preview_success(body, preview_id)
    unless ascii_json_body?(body) && !body.match?(%r{[/\\]})
      return failure(:invalid_runtime_response)
    end
    expected = {"preview_id" => preview_id, "status" => "connected"}
    return failure(:invalid_runtime_response) unless JSON.parse(body, allow_duplicate_key: false) == expected

    Response.new(200, JSON.generate(expected), "application/json")
  rescue JSON::ParserError
    failure(:invalid_runtime_response)
  end

  def cancel_success(body, sandbox_id)
    return failure(:invalid_runtime_response) unless ascii_json_body?(body)

    result = JSON.parse(body, allow_comments: false, allow_duplicate_key: false, max_nesting: 4)
    unless result.is_a?(Hash) && result.keys.sort == %w[sandbox_id status] && result["sandbox_id"] == sandbox_id &&
        %w[running exited].include?(result["status"])
      return failure(:invalid_runtime_response)
    end

    Response.new(200, JSON.generate(result), "application/json")
  rescue JSON::ParserError
    failure(:invalid_runtime_response)
  end

  def ascii_json_body?(body)
    [Encoding::BINARY, Encoding::UTF_8, Encoding::US_ASCII].include?(body.encoding) && body.ascii_only?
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
