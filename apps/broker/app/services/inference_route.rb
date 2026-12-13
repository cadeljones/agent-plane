require "uri"

class InferenceRoute
  attr_reader :url, :model, :digest

  def initialize(route, url, model, key_file: nil)
    uri = URI.parse(url)
    unless uri.is_a?(URI::HTTPS) && uri.hostname.present? && !uri.userinfo && !uri.query && !uri.fragment &&
        uri.path == "/v1/#{route}" && !uri.hostname.include?("%") && /\A[A-Za-z0-9][A-Za-z0-9_.:\/-]{0,199}\z/.match?(model)
      raise ArgumentError, "Invalid inference route"
    end
    @url = url.freeze
    @model = model.freeze
    @messages = route == "messages"
    @key = read_key(key_file) if key_file
    binding = [route, url, model]
    binding << Digest::SHA256.hexdigest(@key) if @key
    @digest = Digest::SHA256.hexdigest(JSON.generate(binding)).freeze
    freeze
  end

  def inspect = "#<InferenceRoute url=#{url.inspect} model=#{model.inspect}>"

  def disclosed_in?(event) = @key && event.include?(@key)

  def headers
    if @messages
      headers = {"anthropic-version" => "2023-06-01"}
      headers["x-api-key"] = @key if @key
      headers
    elsif @key
      {"Authorization" => "Bearer #{@key}"}
    else
      {}
    end
  end

  private

  def read_key(path)
    File.open(path, File::RDONLY | File::NOFOLLOW | File::NONBLOCK) do |file|
      stat = file.stat
      unless stat.file? && stat.nlink == 1 && (stat.mode & 0o077).zero? && stat.size.between?(1, 8192)
        raise ArgumentError, "Expected a private provider key file"
      end
      data = JSON.parse(file.read(8193), allow_duplicate_key: false, max_nesting: 2)
      unless data.is_a?(Hash) && data.keys.sort == %w[api_key model url] && data["url"] == @url && data["model"] == @model
        raise ArgumentError, "Provider key does not match inference route"
      end
      key = data["api_key"]
      unless key.is_a?(String) && key.bytesize.between?(24, 4096) && BrokerSettings::TOKEN.match?(key) && !key.start_with?("sk-ant-oat")
        raise ArgumentError, "Invalid provider API key"
      end
      key.freeze
    end
  rescue JSON::ParserError, TypeError
    raise ArgumentError, "Invalid provider key file", cause: nil
  end
end
