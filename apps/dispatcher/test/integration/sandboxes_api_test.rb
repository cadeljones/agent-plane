require "test_helper"

class SandboxesApiTest < ActionDispatch::IntegrationTest
  include SandboxFixtures

  self.use_transactional_tests = false
  setup { SandboxOperation.delete_all }
  teardown { SandboxOperation.delete_all }

  PATH = "/v1/sandboxes"
  AUTH = {"Authorization" => "Bearer #{OPERATOR_TOKEN}"}.freeze

  test "forwards the exact signed launch and service bearer to the Broker over a Unix socket" do
    with_broker(unix: true) do
      token = sign
      reply 200, sandbox("running")
      submit(token)
      assert_response :ok
      assert_equal sandbox("running"), response.parsed_body
      method, path, headers, body = @broker_requests.pop(true)
      assert_equal ["POST", PATH], [method, path]
      assert_equal "localhost", headers.fetch("host")
      assert_equal "Bearer #{BROKER_TOKEN}", headers.fetch("authorization")
      assert_equal "application/json", headers.fetch("content-type").split(";", 2).first
      assert_equal({"launch" => token}, JSON.parse(body))
      assert_equal Digest::SHA256.hexdigest(token), SandboxOperation.sole.launch_digest

      reply 200, sandbox("running")
      get "#{PATH}/#{SANDBOX_ID}", headers: AUTH
      assert_response :ok
      assert_equal sandbox("running"), response.parsed_body
      method, path, headers = @broker_requests.pop(true)
      assert_equal ["GET", "#{PATH}/#{SANDBOX_ID}"], [method, path]
      assert_equal "Bearer #{BROKER_TOKEN}", headers.fetch("authorization")
    end
  end

  test "authenticates every endpoint and scopes inspect and list to owned records" do
    with_broker do
      post PATH, params: {launch: sign}, as: :json
      assert_response :unauthorized
      assert_equal "Bearer", response.headers["WWW-Authenticate"]
      get PATH, headers: {"Authorization" => "Bearer #{BROKER_TOKEN}"}
      assert_response :unauthorized
      get "#{PATH}/#{SANDBOX_ID}"
      assert_response :unauthorized

      settings = Rails.application.config.x.dispatcher
      SandboxOperation.create!(settings.launch_bindings.except("aud").merge(
        owner: "someone-else", broker_id: settings.broker_id, operation_id: OPERATION_ID,
        sandbox_id: SANDBOX_ID, launch_digest: "digest", status: "running"
      ))
      get "#{PATH}/#{SANDBOX_ID}", headers: AUTH
      assert_response :not_found
      assert_equal({"error" => "unknown_sandbox"}, response.parsed_body)
      get PATH, headers: AUTH
      assert_response :ok
      assert_equal "no-store", response.headers["Cache-Control"]
      assert_equal({"sandboxes" => []}, response.parsed_body)
      assert @broker_requests.empty?
    end
  end

  test "refuses malformed bodies and does not forward invalid or mismatched signed launches" do
    with_broker do
      post PATH, params: '{"launch":"a","launch":"b"}', headers: AUTH.merge("Content-Type" => "application/json")
      assert_response :bad_request
      post "#{PATH}?project=other", params: {launch: sign}, headers: AUTH, as: :json
      assert_response :bad_request
      post PATH, params: {launch: sign, project: "other"}, headers: AUTH, as: :json
      assert_response :bad_request

      now = Time.now.to_i
      claims = launch_claims(now)
      %w[aud project compartment policy_revision repository].each do |binding|
        submit(sign(claims.merge(binding => "mismatch")))
        assert_response :forbidden
      end
      [sign(claims, key: OpenSSL::PKey.generate_key("ED25519")), sign(claims, header: {alg: "none", typ: "JWT"}),
       sign(claims, header: '{"alg":"EdDSA","alg":"EdDSA","typ":"JWT"}'), sign(claims.merge("iat" => now + 10)),
       sign(launch_claims(now - 61)), sign(claims.merge("exp" => now + 301)), sign(claims.merge("command" => "bad\0command")),
       sign(claims.merge("cpus" => 1.0)), sign(claims.merge("jti" => "A" * 32)), "#{sign(claims)}="].each do |token|
        submit(token)
        assert_response :forbidden
      end
      assert_empty SandboxOperation.all
      assert @broker_requests.empty?
    end
  end

  test "retries the same operation after an unconfirmed request and reconnect, even after authorization expiry" do
    with_broker do
      token = sign
      reply nil
      submit(token)
      assert_response :bad_gateway
      assert_equal({"error" => "broker_unconfirmed"}, response.parsed_body)
      assert_nil SandboxOperation.sole.sandbox_id
      get PATH, headers: AUTH
      assert_equal({"sandboxes" => []}, response.parsed_body)

      ActiveRecord::Base.connection_pool.disconnect!
      reset!
      travel 61.seconds do
        reply 200, sandbox("running")
        submit(token)
        assert_response :ok
        assert_equal [token, token], 2.times.map { JSON.parse(@broker_requests.pop(true).last).fetch("launch") }
        submit(sign(launch_claims.merge("command" => "different")))
        assert_response :conflict
      end
      assert_equal 1, SandboxOperation.count
      assert_equal SANDBOX_ID, SandboxOperation.sole.sandbox_id
      assert @broker_requests.empty?
    end
  end

  test "records exited output and preserves it after a stale launch reply and expiry" do
    with_broker do
      token = sign
      reply 200, sandbox("exited")
      submit(token)
      assert_response :ok
      assert_equal sandbox("exited"), response.parsed_body

      output = {"exit_code" => 17, "stdout" => "hello\n", "stderr" => "bad\n"}
      reply 200, sandbox("exited").merge(output, "ignored" => "internal")
      get "#{PATH}/#{SANDBOX_ID}", headers: AUTH
      assert_response :ok
      assert_equal sandbox("exited").merge(output), response.parsed_body

      reply 200, sandbox("running")
      submit(token)
      assert_response :ok
      ActiveRecord::Base.connection_pool.disconnect!
      reset!
      get PATH, headers: AUTH
      assert_equal({"sandboxes" => [sandbox("exited").merge(output)]}, response.parsed_body)

      reply 200, sandbox("expired")
      get "#{PATH}/#{SANDBOX_ID}", headers: AUTH
      assert_response :ok
      assert_equal sandbox("expired"), response.parsed_body
      assert_equal output, SandboxOperation.sole.output
      get PATH, headers: AUTH
      assert_equal({"sandboxes" => [sandbox("expired")]}, response.parsed_body)
    end
  end

  test "passes through documented Broker launch errors and rejects unexpected replies" do
    with_broker do
      token = sign
      {400 => "invalid_request", 401 => "unauthorized", 403 => "launch_not_authorized", 409 => "capacity_exhausted", 502 => "provisioner_unconfirmed"}.each do |status, code|
        reply status, {"error" => code}
        submit(token)
        assert_response status
        assert_equal({"error" => code}, response.parsed_body)
      end
      reply 200, sandbox("invented")
      submit(token)
      assert_response :bad_gateway
      assert_nil SandboxOperation.sole.sandbox_id

      reply 200, sandbox("running")
      submit(token)
      assert_response :ok
      reply 200, sandbox("exited")
      get "#{PATH}/#{SANDBOX_ID}", headers: AUTH
      assert_response :bad_gateway
      reply 200, sandbox("running").merge("sandbox_id" => "3" * 32)
      get "#{PATH}/#{SANDBOX_ID}", headers: AUTH
      assert_response :bad_gateway
      assert_nil SandboxOperation.sole.output
    end
  end

  test "requires distinct tokens and a strict Unix socket path or safe HTTP origin" do
    %w[unix:relative.sock unix:/tmp/broker.sock unix://host/tmp/broker.sock unix:////tmp/broker.sock unix:///tmp/../broker.sock
       unix:///tmp/%00.sock unix:///tmp/broker.sock?query unix:///tmp/broker.sock#fragment unix:/// http://broker].each do |url|
      assert_raises(ArgumentError) { configure(url) }
    end
    assert_raises(ArgumentError) { configure("http://127.0.0.1", "DISPATCHER_OPERATOR_TOKEN" => BROKER_TOKEN) }
    configure("https://broker.example.test")
    assert_equal "https://broker.example.test/v1/sandboxes", Rails.application.config.x.dispatcher.broker_uri.to_s
  end

  private

  def submit(token)
    post PATH, params: {launch: token}, headers: AUTH, as: :json
  end

  def sandbox(status)
    {"sandbox_id" => SANDBOX_ID, "status" => status}
  end
end
