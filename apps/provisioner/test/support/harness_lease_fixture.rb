module HarnessLeaseFixture
  HARNESS_ID = "7" * 32
  SESSION_ID = "8" * 32
  SEALED = "SEcr3t_" * 16

  def harness_claims(now = Time.now.to_i)
    {"aud" => SignedLeaseFixture::RUNTIME_ID, "jti" => SignedLeaseFixture::OPERATION_ID, "sub" => HARNESS_ID,
     "session_id" => SESSION_ID, "project" => "owner/repo", "compartment" => "personal", "iat" => now - 2, "exp" => now + 60,
     "harness" => "pi", "interface" => "rpc", "model_id" => "provider/model", "sandbox_id" => nil,
     "cpus" => 1, "memory_mib" => 1536, "sealed" => SEALED}
  end

  def sign_harness(payload = harness_claims, type: "ap-harness+jwt", **options)
    sign(payload, header: {alg: "EdDSA", typ: type}, **options)
  end

  def suspend_claims(now = Time.now.to_i)
    {"aud" => SignedLeaseFixture::RUNTIME_ID, "sub" => HARNESS_ID, "iat" => now - 1, "exp" => now + 59}
  end
end
