require "base64"
require "digest"

class ImageAttachment
  DATA_URI_PATTERN = /\Adata:image\/(png|jpeg|gif|webp);base64,([A-Za-z0-9+\/]+={0,2})\z/
  MAX_DECODED_BYTES = 5 * 1024 * 1024
  MAX_BODY_BYTES = 7 * 1024 * 1024
  MAX_FILENAME_BYTES = 255

  class Invalid < StandardError; end
  class TooLarge < StandardError; end

  attr_reader :media_type, :byte_size, :sha256, :filename

  def initialize(data_uri:, filename: nil)
    raise Invalid, "data_uri must be a string" unless data_uri.is_a?(String)

    match = DATA_URI_PATTERN.match(data_uri)
    raise Invalid, "unsupported attachment URI" unless match

    subtype = match[1]
    encoded = match[2]
    raise TooLarge, "attachment exceeds maximum allowed size" if estimated_decoded_bytes(encoded) > MAX_DECODED_BYTES

    decoded = Base64.strict_decode64(encoded)
    raise Invalid, "attachment payload is empty" if decoded.empty?
    raise TooLarge, "attachment exceeds maximum allowed size" if decoded.bytesize > MAX_DECODED_BYTES

    @filename = validate_filename(filename)
    @media_type = "image/#{subtype}"
    @byte_size = decoded.bytesize
    @sha256 = Digest::SHA256.hexdigest(decoded)
    freeze
  rescue ArgumentError
    raise Invalid, "invalid base64 encoding"
  end

  def as_api_json(session_id:)
    result = {
      "session_id" => session_id,
      "media_type" => media_type,
      "byte_size" => byte_size,
      "sha256" => sha256
    }
    result["filename"] = filename unless filename.nil?
    result
  end

  private

  def estimated_decoded_bytes(encoded)
    (encoded.bytesize * 3) / 4
  end

  def validate_filename(value)
    return nil if value.nil?
    raise Invalid, "filename must be a string" unless value.is_a?(String)

    if value.empty? || value.bytesize > MAX_FILENAME_BYTES || value.include?("/") || value.include?("\\") ||
        value.include?("\0") || %w[. ..].include?(value)
      raise Invalid, "invalid filename"
    end

    value.dup.freeze
  end
end
