class InferenceEvents
  MAX_EVENT = 1024 * 1024
  MESSAGE_TYPES = %w[message_start content_block_start content_block_delta content_block_stop message_delta message_stop ping].freeze

  attr_reader :usage

  def initialize(route)
    @chat = route == "chat/completions"
    @pending = +"".b
    @usage = {}
    @bytes = 0
  end

  def feed(chunk)
    @bytes += chunk.bytesize
    raise InferenceStream::Interrupted if @bytes > InferenceStream::MAX_RESPONSE
    @pending << chunk
    while (boundary = /\r?\n\r?\n/.match(@pending))
      raise InferenceStream::Interrupted if boundary.begin(0) > MAX_EVENT
      event = parse(@pending.slice!(0, boundary.end(0)))
      yield event if event
    end
    raise InferenceStream::Interrupted if @pending.bytesize > MAX_EVENT
  end

  def complete? = @done && @pending.empty?

  private

  def parse(event)
    name = nil
    lines = []
    event.each_line(chomp: true) do |line|
      next if line.empty? || line.start_with?(":")
      if line.start_with?("event:") && !name
        name = line.delete_prefix("event:").strip
      elsif line.start_with?("data:")
        lines << line.delete_prefix("data:").strip
      else
        raise InferenceStream::Interrupted
      end
    end
    return if lines.empty? && !name
    raise InferenceStream::Interrupted if @done
    raw = lines.join("\n")
    if @chat && !name && raw == "[DONE]" && @started
      @done = true
      return "data: [DONE]\n\n"
    end
    data = JSON.parse(raw, allow_duplicate_key: false)
    raise InferenceStream::Interrupted unless data.is_a?(Hash) && !data.key?("error")
    if @chat
      choices = data["choices"]
      unless !name && choices.is_a?(Array) && choices.all? { |choice| choice.is_a?(Hash) && !choice.key?("error") && choice["finish_reason"] != "error" }
        raise InferenceStream::Interrupted
      end
      @started = true if choices.any?
    else
      name ||= data["type"]
      unless MESSAGE_TYPES.include?(name) && data["type"] == name && (@started || %w[message_start ping].include?(name))
        raise InferenceStream::Interrupted
      end
      @started = true if name == "message_start"
      @done = true if name == "message_stop"
    end
    record_usage(data["usage"] || (data["message"]["usage"] if data["message"].is_a?(Hash)))
    prefix = name ? "event: #{name}\n" : ""
    "#{prefix}data: #{JSON.generate(data)}\n\n"
  end

  def record_usage(usage)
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
