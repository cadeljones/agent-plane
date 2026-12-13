require "test_helper"

class PreviewsApiTest < ActionDispatch::IntegrationTest
  include SandboxFixtures

  AUTH = {"Authorization" => "Bearer #{OPERATOR_TOKEN}"}.freeze
  PATH = "/v1/previews"
  SESSION = "3" * 32
  ID = "4" * 32

  setup do
    @scope = launch_claims.slice("aud", "project", "repository", "compartment", "policy_revision", "iat")
      .merge("exp" => Time.now.to_i + 30, "session_id" => SESSION)
    @claims = @scope.merge("jti" => ID, "sub" => SANDBOX_ID, "port" => 3000, "audience" => "operator", "lease_seconds" => 300)
    @result = {"preview_id" => ID, "sandbox_id" => SANDBOX_ID, "port" => 3000,
      "audience" => "operator", "expires_at" => Time.now.to_i + 120, "status" => "connected"}
    @workspace = SandboxOperation.create!(@scope.except("aud", "iat", "exp").merge(owner: "operator",
      broker_id: "test-broker", operation_id: OPERATION_ID, sandbox_id: SANDBOX_ID, launch_digest: "digest", status: "running"))
  end

  test "authenticates operator and requires exact signed scope, live placement and private audience" do
    with_broker do
      post PATH, params: {launch: token}, as: :json
      assert_response :unauthorized
      post "#{PATH}/#{ID}/revoke", params: {launch: revoke_token}, as: :json
      assert_response :unauthorized
      [{"sub" => ID}, {"session_id" => ID}, {"project" => "other"}, {"port" => 3000.0}, {"port" => 0},
        {"audience" => "public"}, {"exp" => Time.now.to_i - 1}, {"url" => "http://elsewhere"}].each do |change|
        submit(token(change))
        assert_response :forbidden
      end
      submit(sign(@claims))
      assert_response :forbidden
      @workspace.update!(owner: "other")
      submit(token)
      assert_response :forbidden
      @workspace.update!(owner: "operator", status: "suspended")
      submit(token)
      assert_response :forbidden
      assert_equal 0, PreviewOperation.count
      assert @broker_requests.empty?
    end
  end

  test "records the exact operation before forwarding, retries without a retarget, and revokes after suspension" do
    with_broker(unix: true) do
      launch = token
      reply nil
      submit(launch)
      assert_response :bad_gateway
      operation = PreviewOperation.sole
      assert_equal Digest::SHA256.hexdigest(launch), operation.launch_digest
      assert_nil operation.expires_at
      submit(token("port" => 4000))
      assert_response :conflict
      reply 200, @result
      travel(35.seconds) { submit(launch) }
      assert_response :ok
      assert_equal @result, response.parsed_body
      assert_equal "no-store", response.headers["Cache-Control"]
      assert_equal @result["expires_at"], operation.reload.expires_at
      2.times { assert_forwarded(PATH, launch) }
      @workspace.update!(status: "suspended")
      revoke(revoke_token("session_id" => OPERATION_ID))
      assert_response :forbidden
      reply 200, preview_id: ID, status: "revoked"
      revoke(revoke_token)
      assert_response :ok
      assert_forwarded("#{PATH}/#{ID}/revoke", revoke_token)
      assert operation.reload.revoked_at
      @workspace.update!(status: "running")
      submit(launch)
      assert_response :conflict
      assert @broker_requests.empty?
    end
  end

  test "a late first confirmation cannot extend the original authorization or race suspension" do
    with_broker do
      reply nil
      submit(token)
      assert_response :bad_gateway
      travel 350.seconds do
        reply 200, @result.merge("expires_at" => Time.now.to_i + 50)
        submit(token)
        assert_response :bad_gateway
        assert_nil PreviewOperation.sole.expires_at
      end
      preview = PreviewOperation.sole
      preview.sandbox_operation
      @workspace.update!(status: "suspended")
      assert_raises(PreviewOperation::Conflict) { preview.confirm!(@result, 300, @claims.fetch("exp")) }
      assert_nil preview.reload.expires_at
    end
  end

  test "comments cannot disguise non-JSON preview receipts" do
    with_broker do
      reply 200, "/*note*/#{JSON.generate(@result)}"
      submit(token)
      assert_response :bad_gateway
      assert_nil PreviewOperation.sole.expires_at
      reply 200, "/*note*/#{JSON.generate(preview_id: ID, status: "revoked")}"
      revoke(revoke_token)
      assert_response :bad_gateway
      assert_nil PreviewOperation.sole.revoked_at
    end
  end

  test "rejects contradictory or overbroad receipts without returning secrets" do
    with_broker do
      [{"preview_id" => SESSION}, {"sandbox_id" => ID}, {"port" => 3000.0}, {"audience" => "public"},
        {"expires_at" => Time.now.to_i + 400}, {"lease" => "secret"}].each do |change|
        reply 200, @result.merge(change)
        submit(token)
        assert_response :bad_gateway
        assert_equal({"error" => "broker_unconfirmed"}, response.parsed_body)
        assert_nil PreviewOperation.sole.expires_at
      end
      reply 503, error: "preview_busy"
      submit(token)
      assert_response :service_unavailable
      reply 200, preview_id: SESSION, status: "revoked"
      revoke(revoke_token)
      assert_response :bad_gateway
      assert_nil PreviewOperation.sole.revoked_at
    end
  end

  private

  def token(changes = {})
    sign(@claims.merge(changes), header: {alg: "EdDSA", typ: "ap-preview-request+jwt"})
  end

  def revoke_token(changes = {})
    sign(@scope.merge("sub" => ID).merge(changes), header: {alg: "EdDSA", typ: "ap-preview-revoke+jwt"})
  end

  def submit(launch)
    post PATH, params: {launch: launch}, headers: AUTH, as: :json
  end

  def revoke(launch)
    post "#{PATH}/#{ID}/revoke", params: {launch: launch}, headers: AUTH, as: :json
  end

  def assert_forwarded(path, launch)
    method, target, headers, body = @broker_requests.pop(true)
    assert_equal ["POST", path], [method, target]
    assert_equal "Bearer #{BROKER_TOKEN}", headers.fetch("authorization")
    assert_equal({"launch" => launch}, JSON.parse(body))
  end
end
