require "openssl"

class ProvisionerConfiguration
  attr_reader :broker_authorization, :runtime_authorization, :runtime_id, :runtime_socket, :lease_public_key

  def initialize(env)
    @surface = env.fetch("PROVISIONER_SURFACE", "direct")
    raise ArgumentError, "Invalid PROVISIONER_SURFACE" unless %w[direct nomad].include?(@surface)

    @surface = @surface.dup.freeze
    @broker_authorization = bearer(env, "PROVISIONER_BROKER_TOKEN")
    @runtime_authorization = bearer(env, "PROVISIONER_RUNTIME_TOKEN")
    @runtime_id = env.fetch("PROVISIONER_RUNTIME_ID").dup.freeze
    @runtime_socket = env.fetch("PROVISIONER_RUNTIME_SOCKET").dup.freeze
    raise ArgumentError, "Runtime ID must not be empty" if @runtime_id.strip.empty?
    raise ArgumentError, "Runtime socket must be an absolute path" unless @runtime_socket.start_with?("/")

    pem = File.read(env.fetch("PROVISIONER_LEASE_PUBLIC_KEY_FILE"))
    raise ArgumentError, "Expected a PEM public key" unless pem.start_with?("-----BEGIN PUBLIC KEY-----\n")

    @lease_public_key = OpenSSL::PKey.read(pem)
    raise ArgumentError, "Expected an Ed25519 public key" unless @lease_public_key.oid == "ED25519"

    freeze
  end

  def nomad?
    @surface == "nomad"
  end

  private

  def bearer(env, name)
    token = env.fetch(name)
    raise ArgumentError, "Invalid bearer token in #{name}" unless /\A[A-Za-z0-9._~+\/-]+=*\z/.match?(token)

    "Bearer #{token}".freeze
  end
end
