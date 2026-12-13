require "httpx"

class InferenceStream
  MAX_RESPONSE = 16 * 1024 * 1024
  MAX_EVENT = 1024 * 1024
  TRANSPORT_ERRORS = [HTTPX::Error, SocketError, SystemCallError, IOError, OpenSSL::SSL::SSLError].freeze

  def initialize(call, provider)
    @call = call
    @provider = provider
    @usage = {}
    @outcome = "interrupted"
  end

  def open(data)
    headers = {"Accept" => "text/event-stream", "Accept-Encoding" => "identity", "Connection" => "close"}
    headers["anthropic-version"] = "2023-06-01" if @call.route == "messages"
    data["model"] = @provider.model
    data["stream_options"] = {"include_usage" => true} if @call.route == "chat/completions"
    @session = HTTPX.plugin(:stream).with(headers: headers, http1_class: BoundedHttp1, debug: Logger.new(nil),
      ssl: {alpn_protocols: ["http/1.1"]}, timeout: {connect_timeout: 5, total_request_timeout: 240},
      max_response_body_size: MAX_RESPONSE, decompress_response_body: false)
    @stream = @session.post(@provider.url, json: data, stream: true)
    return true if @stream.status == 200 && @stream.headers["content-type"].to_s.split(";").first == "text/event-stream"
    close
    false
  rescue *TRANSPORT_ERRORS
    close
    false
  end

  def each
    bytes = 0
    pending = +"".b
    @stream.each do |chunk|
      bytes += chunk.bytesize
      raise IOError if bytes > MAX_RESPONSE
      pending << chunk
      while (index = pending.index("\n"))
        raise IOError if index > MAX_EVENT
        line = pending.slice!(0, index + 1)
        observe(line) if line.start_with?("data:")
        yield line
      end
      raise IOError if pending.bytesize > MAX_EVENT
    end
    @outcome = "completed" if @done && pending.empty?
  rescue *TRANSPORT_ERRORS, JSON::ParserError
    @outcome = "upstream_error"
    raise IOError, "inference stream interrupted", cause: nil
  ensure
    close
  end

  def close
    return if @closed
    @closed = true
    @session&.close
    @call.update!(finished_at: Time.now, outcome: @outcome, **@usage)
    Rails.logger.info("inference #{@outcome} session_id=#{@call.session_id} request=#{@call.id}")
  end

  private

  def observe(line)
    raw = line.delete_prefix("data:").strip
    if raw == "[DONE]"
      @done = true
      return
    end
    data = JSON.parse(raw, allow_duplicate_key: false)
    raise IOError unless data.is_a?(Hash)
    @done = true if data["type"] == "message_stop"
    usage = data["usage"] || (data["message"]["usage"] if data["message"].is_a?(Hash))
    return unless usage.is_a?(Hash)
    input = usage["prompt_tokens"] || usage["input_tokens"]
    output = usage["completion_tokens"] || usage["output_tokens"]
    @usage[:input_tokens] = input if valid?(input)
    @usage[:output_tokens] = output if valid?(output)
  end

  def valid?(value)
    value.is_a?(Integer) && value.between?(0, 2**31 - 1)
  end
end
