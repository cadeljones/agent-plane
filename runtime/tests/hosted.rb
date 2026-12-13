require "base64"
require "fileutils"
require "json"
require "openssl"
require "securerandom"
require "socket"
require "timeout"
require "tmpdir"

def encode(value)
  Base64.urlsafe_encode64(value, padding: false)
end

def sign(type, claims)
  input = [JSON.generate(alg: "EdDSA", typ: type), JSON.generate(claims)].map { |part| encode(part) }.join(".")
  input + "." + encode(@key.sign(nil, input))
end

def request(path, data = nil, token: @service, expected: 200)
  result = Timeout.timeout(10) do
    UNIXSocket.open("runtime.sock") do |client|
      body = data ? JSON.generate(data) : ""
      client.write("#{data ? "POST" : "GET"} /v1/#{path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer #{token}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: #{body.bytesize}\r\n\r\n#{body}")
      client.read
    end
  end
  head, payload = result.split("\r\n\r\n", 2)
  code = head.split[1].to_i
  raise "#{path}: HTTP #{code}, expected #{expected}" unless Array(expected).include?(code)
  JSON.parse(payload) if code == 200
end

def wait_for(path, status)
  Timeout.timeout(90) do
    loop do
      current = request(path, expected: [200, 503])&.fetch("status")
      break if current == status
      raise "#{path} exited before #{status}" if current == "exited"
      sleep 0.1
    end
  end
  puts "#{path} #{status}"
end

def start
  @pid = spawn(ENV.fetch("RUNTIME"), ".")
  Timeout.timeout(10) do
    loop do
      begin
        UNIXSocket.open("runtime.sock", &:close)
        break
      rescue Errno::ENOENT, Errno::ECONNREFUSED
        sleep 0.1
      end
    end
  end
end

def stop
  Process.kill("TERM", @pid)
  Process.wait(@pid)
  @pid = nil
end

def lease(harness, interface, generation)
  @id = SecureRandom.hex(16)
  @pane = encode(SecureRandom.random_bytes(64))
  @model = encode(SecureRandom.random_bytes(64))
  @handoff = encode(SecureRandom.random_bytes(64))
  secrets = {generation: generation, pane_token: @pane, model_token: @model, handoff_key: @handoff,
    tool_token: encode(SecureRandom.random_bytes(64)), workspace_token: @workspace}
  cipher = OpenSSL::Cipher.new("aes-256-gcm").encrypt
  cipher.key = @host_key
  nonce = cipher.random_iv
  cipher.auth_data = "ap-harness-v1:lab:#{@id}"
  sealed = nonce + cipher.update(JSON.generate(secrets)) + cipher.final + cipher.auth_tag
  now = Time.now.to_i
  {aud: "lab", jti: SecureRandom.hex(16), sub: @id, session_id: @session, project: "example", compartment: "lab",
    iat: now, exp: now + 120, harness: harness, interface: interface, model_id: harness == "pi" ? "fixture" : "claude-sonnet-4-6",
    sandbox_id: @sandbox, cpus: 1, memory_mib: 1536, sealed: encode(sealed)}
end

def launch(claims)
  token = sign("ap-harness+jwt", claims)
  request("harnesses", {lease: token}, token: @pane, expected: 401)
  request("harnesses", {lease: sign("JWT", claims)}, expected: 403)
  request("harnesses", {lease: sign("ap-harness+jwt", claims.merge(sub: SecureRandom.hex(16)))}, expected: 403)
  request("harnesses", {lease: sign("ap-harness+jwt", claims.except(:sandbox_id))}, expected: 403)
  request("harnesses", {lease: sign("ap-harness+jwt", claims.merge(cpus: 2))}, expected: 403)
  2.times do
    response = request("harnesses", {lease: token})
    raise "invalid harness receipt" unless response.keys.sort == %w[harness_id status] && response["harness_id"] == @id
  end
  request("sandboxes/#{@id}", expected: 404)
  request("harnesses/#{@sandbox}", expected: 404)
  @offset = nil
end

def exchange(input = "", eof: false)
  frame = request("harnesses/#{@id}/pane", {offset: @offset, input: encode(input), eof: eof}, token: @pane)
  output = Base64.urlsafe_decode64(frame.fetch("data"))
  raise "unexpected pane offset" unless frame.fetch("offset") == (@offset || 0) + output.bytesize
  @offset = frame.fetch("offset")
  output
end

def suspend
  now = Time.now.to_i
  grant = {sub: @id, aud: "lab", iat: now, exp: now + 45}
  path = "harnesses/#{@id}"
  request("#{path}/suspend", {lease: sign("ap-suspend+jwt", grant)}, expected: 403)
  request("#{path}/suspend", {lease: sign("ap-harness-suspend+jwt", grant)})
  wait_for(path, "suspended")
  request("#{path}/pane", {offset: nil, input: "", eof: false}, token: @pane, expected: 410)
  raise "engine state retained" unless Dir.empty?("jobs/#{@id}/engine")
  if @docker
    receipt = JSON.parse(File.read("jobs/#{@id}/removed-container"))
    raise "missing container identity" unless receipt.fetch("id").match?(/\A[0-9a-f]{64}\z/)
    UNIXSocket.open(@docker.fetch("socket")) do |socket|
      socket.write("GET /v1.47/containers/#{receipt.fetch('id')}/json HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
      raise "container retained" unless socket.gets.split[1] == "404"
    end
  end
end

def gateway(server, previous)
  Thread.new do
    Timeout.timeout(60) do
      2.times do |turn|
        socket = server.accept
        begin
          raise "wrong model destination" unless socket.gets == "POST /v1/harnesses/#{@id}/chat/completions HTTP/1.1\r\n"
          headers = {}
          while (line = socket.gets) != "\r\n"
            name, value = line.split(":", 2)
            headers[name.downcase] = value.strip
          end
          proof = headers.fetch("authorization").match(/\ABearer v1\.(\d+)\.([0-9a-f]{32})\.([0-9a-f]{64})\z/)
          raise "model proof missing" unless proof && (Time.now.to_i - proof[1].to_i).abs < 10
          message = ["ap-model-request-v1", @id, "chat/completions", "fixture", proof[1], proof[2]].join("\n")
          raise "invalid proof" unless proof[3] == OpenSSL::HMAC.hexdigest("SHA256", @model, message)
          raise "reused proof" if @last_proof == proof[2]
          @last_proof = proof[2]
          body = socket.read(Integer(headers.fetch("content-length")))
          raise "credential in prompt" if [@workspace, @model, @pane, @handoff].any? { |secret| body.include?(secret) }
          messages = JSON.generate(JSON.parse(body).fetch("messages"))
          raise "missing resumed context" if previous && !messages.include?(previous)
          if turn.zero?
            delta = {role: "assistant", tool_calls: [{index: 0, id: "call_#{@id}", type: "function",
              function: {name: "read", arguments: JSON.generate(path: "README")}}]}
          else
            raise "missing workspace result" unless messages.include?("Hello World!")
            delta = {role: "assistant", content: "REPLY_#{@id}"}
          end
          text = [[delta, nil], [{}, turn.zero? ? "tool_calls" : "stop"]].map do |part, reason|
            data = {id: "fixture", object: "chat.completion.chunk", created: 0, model: "fixture",
              choices: [{index: 0, delta: part, finish_reason: reason}],
              usage: {prompt_tokens: 20, completion_tokens: 10, total_tokens: 30}}
            "data: #{JSON.generate(data)}\n\n"
          end.join + "data: [DONE]\n\n"
          socket.write("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/event-stream\r\nContent-Length: #{text.bytesize}\r\n\r\n#{text}")
        ensure
          socket.close
        end
      end
    end
  end
end

def exercise
  now = Time.now.to_i
  claims = {aud: "lab", sub: @sandbox, jti: SecureRandom.hex(16), iat: now, exp: now + 300, cpus: 1, memory_mib: 512,
    repository: "octocat/Hello-World", workspace: {id: @sandbox, resume_from: nil, session_id: @session, project: "example",
      compartment: "lab", token_sha256: OpenSSL::Digest::SHA256.hexdigest(@workspace)}}
  request("sandboxes", {lease: sign("JWT", claims)})
  wait_for("sandboxes/#{@sandbox}", "running")
  UNIXServer.open("gateway.sock") do |server|
    previous = nil
    old = encode(SecureRandom.random_bytes(64))
    2.times do |index|
      launch(lease("pi", "rpc", index + 1))
      wait_for("harnesses/#{@id}", "running")
      stop
      start
      wait_for("harnesses/#{@id}", "running")
      request("harnesses/#{@id}/pane", {offset: nil, input: "", eof: false}, token: old, expected: 401)
      if index.zero?
        now = Time.now.to_i
        grant = sign("ap-suspend+jwt", {sub: @sandbox, aud: "lab", iat: now, exp: now + 60})
        request("sandboxes/#{@sandbox}/suspend", {lease: grant})
        wait_for("sandboxes/#{@sandbox}", "suspended")
        replacement = SecureRandom.hex(16)
        @workspace = encode(OpenSSL::HMAC.digest("SHA512", @handoff, "ap-workspace-v1:#{replacement}"))
        binding = claims.fetch(:workspace).merge(resume_from: @sandbox, token_sha256: OpenSSL::Digest::SHA256.hexdigest(@workspace))
        wake = claims.merge(sub: replacement, jti: SecureRandom.hex(16), workspace: binding)
        request("sandboxes", {lease: sign("JWT", wake)})
        @sandbox = replacement
        wait_for("sandboxes/#{@sandbox}", "running")
        wait_for("harnesses/#{@id}", "running")
      end
      fixture = gateway(server, previous)
      output = exchange(JSON.generate(type: "prompt", message: "Read README using the remote tool") + "\n")
      Timeout.timeout(70) do
        until output.include?('"type":"agent_end"')
          fixture.value unless fixture.alive?
          output << exchange
        end
      end
      fixture.value
      previous = "REPLY_#{@id}"
      raise "missing streamed reply" unless output.include?(previous)
      old = @pane
      suspend
      File.chmod(0o755, "sessions/#{@session}/data") if index.zero? && @docker
    end
    launch(lease("pi", "rpc", 1))
    wait_for("harnesses/#{@id}", "exited")
    launch(lease("pi", "tui", 3))
    wait_for("harnesses/#{@id}", "running")
    Timeout.timeout(30) do
      output = exchange
      output << exchange until output.include?("\e[")
    end
    if @docker
      exchange("\x10\x11")
      exchange("TESTINPUT")
      Timeout.timeout(10) do
        output = +""
        output << exchange until output.include?("TESTINPUT")
      end
      raise "insecure transcript mode" unless File.stat("sessions/#{@session}/data").mode & 0o7777 == 0o700
    end
    suspend
  end
  now = Time.now.to_i
  %w[suspend archive].each do |action|
    grant = sign("ap-#{action}+jwt", {sub: @sandbox, aud: "lab", iat: now, exp: now + 60})
    request("sandboxes/#{@sandbox}/#{action}", {lease: grant})
    wait_for("sandboxes/#{@sandbox}", action == "archive" ? "archived" : "suspended")
  end
end

def test_directory(&block)
  return Dir.mktmpdir("ap-hosted-", "/tmp", &block) unless ENV.key?("AP_TEST_DOCKER")

  @docker = JSON.parse(File.read(ENV.fetch("AP_TEST_DOCKER")))
  dir = File.realpath(ENV.fetch("AP_TEST_RUNTIME_DIR"))
  stat = File.stat(dir)
  raise "use a private test directory with only an empty sessions mount" unless
    stat.owned? && stat.mode & 0o077 == 0 && Dir.children(dir) == ["sessions"] &&
      !File.symlink?(File.join(dir, "sessions")) && Dir.empty?(File.join(dir, "sessions"))
  yield dir
end

$stdout.sync = true
test_directory do |dir|
  Dir.chdir(dir) do
    @key = OpenSSL::PKey.generate_key("ED25519")
    @service = SecureRandom.hex(32)
    @host_key = SecureRandom.random_bytes(32)
    @session = SecureRandom.hex(16)
    @sandbox = SecureRandom.hex(16)
    @workspace = encode(SecureRandom.random_bytes(64))
    File.write("broker.pem", @key.public_to_pem)
    File.write("provisioner.token", @service)
    config = {host_id: "lab", smolvm: ENV.fetch("AP_SMOLVM")}
    config[:docker] = @docker if @docker
    File.write("runtime.json", JSON.generate(config))
    FileUtils.mkdir_p("harnesses/boot")
    File.write("harnesses/host.key", @host_key.unpack1("H*"))
    FileUtils.cp(ENV.fetch("GUEST"), "harnesses/boot/ap-harness-guest")
    FileUtils.cp(ENV.fetch("PI_IMAGE"), "harnesses/pi.tar") unless @docker
    begin
      start
      exercise
    ensure
      if @pid
        Dir.glob("jobs/*").each do |job|
          File.write("#{job}/suspend", "") unless File.exist?("#{job}/result")
        end
        Timeout.timeout(310) { sleep 0.1 until Dir.glob("jobs/*").all? { |job| File.exist?("#{job}/result") } }
        stop
      end
    end
  end
end
