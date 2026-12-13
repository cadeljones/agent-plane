module PreviewLeaseFixture
  PREVIEW_ID = "3" * 32
  SESSION_ID = "a" * 32
  PREVIEW_HEADER = {alg: "EdDSA", typ: "ap-preview+jwt"}.freeze

  def preview_claims(now = Time.now.to_i)
    {"aud" => SignedLeaseFixture::RUNTIME_ID, "jti" => PREVIEW_ID, "sub" => SignedLeaseFixture::SANDBOX_ID,
     "session_id" => SESSION_ID, "project" => "owner/repo", "compartment" => "personal", "port" => 3000,
     "audience" => "operator", "iat" => now, "exp" => now + 60}
  end

  def sign_preview(payload = preview_claims, header: PREVIEW_HEADER, key: SignedLeaseFixture::SIGNING_KEY)
    sign(payload, header: header, key: key)
  end
end
