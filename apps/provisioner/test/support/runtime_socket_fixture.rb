module RuntimeSocketFixture
  private

  def start_runtime_fixture
    @socket_dir = Dir.mktmpdir("prv-", "/tmp")
    @socket_path = File.join(@socket_dir, "runtime.sock")
    @server = UNIXServer.new(@socket_path)
    @requests = Queue.new
    configure(@socket_path)
  end

  def stop_runtime_fixture
    if @worker
      @worker.kill unless @worker.join(1)
      @worker.value
    end
  ensure
    @server.close
    FileUtils.remove_entry(@socket_dir)
  end

  def broker_headers(token = SignedLeaseFixture::BROKER_TOKEN)
    {"Authorization" => "Bearer #{token}", "Content-Type" => "application/json"}
  end

  def serve(*responses)
    @worker = Thread.new do
      responses.each do |result|
        client = @server.accept
        begin
          request_line = client.gets.chomp
          headers = {}
          while (line = client.gets) && line != "\r\n"
            name, value = line.split(":", 2)
            headers[name.downcase] = value.strip
          end
          body = client.read(headers.fetch("content-length", 0).to_i)
          @requests << [request_line, headers["authorization"], body]
          yield if block_given?
          next unless result
          if result.respond_to?(:call)
            result.call(client)
            next
          end

          status, payload = result
          encoded = payload.is_a?(String) ? payload : JSON.generate(payload)
          client.write("HTTP/1.1 #{status} Response\r\nContent-Type: application/json\r\nContent-Length: #{encoded.bytesize}\r\nConnection: close\r\n\r\n#{encoded}")
        ensure
          client.close
        end
      end
    end
  end

  def received_request
    @requests.pop(timeout: 3) || flunk("host runtime did not receive a request")
  end
end
