require "httpx"
require "json"

class RuntimeClient
  Response = Data.define(:status, :body, :content_type)
  PATH = "http://localhost/v1/sandboxes"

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

  private

  def request(method, url, sandbox_id, **options)
    session = HTTPX.with(
      transport: "unix", addresses: [@configuration.runtime_socket],
      debug_level: 1, debug_redact: true, timeout: {connect_timeout: 2, total_request_timeout: 30},
      headers: {"Authorization" => @configuration.runtime_authorization, "Accept" => "application/json", "Connection" => "close"}
    )
    upstream = session.request(method, url, **options)
    return failure(:runtime_unavailable) if upstream.is_a?(HTTPX::ErrorResponse)

    body = upstream.to_s
    if upstream.status == 200
      return failure(:invalid_runtime_response) unless valid_success?(body, sandbox_id, output: method == :get)

      Response.new(200, body, "application/json")
    elsif (400..599).cover?(upstream.status)
      content_type = upstream.headers["content-type"].to_s.split(";", 2).first
      Response.new(upstream.status, body, (content_type == "application/json") ? content_type : "text/plain")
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

  def valid_success?(body, sandbox_id, output:)
    result = JSON.parse(body, allow_duplicate_key: false)
    return false unless result.is_a?(Hash) && result["sandbox_id"] == sandbox_id && %w[starting running suspended archived exited].include?(result["status"])
    return true unless output && result["status"] == "exited"

    result["exit_code"].is_a?(Integer) && result["stdout"].is_a?(String) && result["stderr"].is_a?(String)
  rescue JSON::ParserError
    false
  end
end
