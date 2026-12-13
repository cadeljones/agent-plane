require "uri"

class InferenceRoute
  attr_reader :url, :model, :digest

  def initialize(route, url, model)
    uri = URI.parse(url)
    unless uri.is_a?(URI::HTTPS) && uri.hostname.present? && !uri.userinfo && !uri.query && !uri.fragment &&
        uri.path == "/v1/#{route}" && !uri.hostname.include?("%") && /\A[A-Za-z0-9][A-Za-z0-9_.:\/-]{0,199}\z/.match?(model)
      raise ArgumentError, "Invalid inference route"
    end
    @url = url.freeze
    @model = model.freeze
    @digest = Digest::SHA256.hexdigest(JSON.generate([route, url, model])).freeze
    freeze
  end
end
