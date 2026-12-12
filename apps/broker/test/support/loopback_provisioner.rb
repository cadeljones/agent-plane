require "socket"

class LoopbackProvisioner
  Request = Data.define(:method, :path, :headers, :body)

  attr_reader :origin, :requests, :replies

  def initialize(&default_reply)
    @server = TCPServer.new("127.0.0.1", 0)
    @origin = "http://127.0.0.1:#{@server.local_address.ip_port}"
    @requests = Queue.new
    @replies = Queue.new
    @thread = Thread.new do
      loop do
        socket = begin
          @server.accept
        rescue IOError
          break
        end
        begin
          method, path = socket.gets.split
          headers = {}
          while (line = socket.gets) && line != "\r\n"
            key, value = line.split(":", 2)
            headers[key.downcase] = value.strip
          end
          body = socket.read(Integer(headers.fetch("content-length", 0)))
          request = Request.new(method, path, headers, body.empty? ? nil : JSON.parse(body))
          @requests << request
          reply = @replies.empty? ? default_reply : @replies.pop
          status, content = reply.call(request)
          next unless status
          socket.write("HTTP/1.1 #{status}\r\nContent-Type: application/json\r\nContent-Length: #{content.bytesize}\r\nConnection: close\r\n\r\n#{content}")
        ensure
          socket.close
        end
      end
    end
  end

  def stop
    @server.close
    @thread.value
  end
end
