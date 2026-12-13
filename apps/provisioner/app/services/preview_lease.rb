class PreviewLease < SignedLease
  CLAIMS = %w[aud audience compartment exp iat jti port project session_id sub].freeze

  def self.verify(compact, configuration)
    raise Invalid unless compact.is_a?(String) && compact.bytesize <= 8192

    claims = decode_grant(compact, configuration, "ap-preview+jwt")
    raise Invalid unless claims.keys.sort == CLAIMS && claims.values.grep(String).all?(&:valid_encoding?)
    raise Invalid unless claims.values_at("jti", "sub", "session_id").all? { |value| valid_id?(value) }
    raise Invalid unless claims.values_at("project", "compartment").all? { |value| scope_name?(value) }
    raise Invalid unless integer_between?(claims["port"], 1024, 65_535) && claims["audience"] == "operator"

    verify_window(claims, 3600)
  end
end
