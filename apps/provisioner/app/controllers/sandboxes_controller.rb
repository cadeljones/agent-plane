require "digest"

class SandboxesController < ActionController::API
  before_action :authenticate_broker

  before_action :load_lease, except: :show
  before_action :load_sandbox, except: :create

  rescue_from SandboxLease::Invalid do
    render_error(:invalid_lease, 403)
  end

  def create
    compact = @compact
    claims = SandboxLease.verify(compact, configuration)
    operation_id, sandbox_id, runtime_id = claims.values_at("jti", "sub", "aud")
    digest = Digest::SHA256.hexdigest(compact)
    operation = reserve(operation_id, sandbox_id, runtime_id, digest)
    return render_error(:operation_conflict, 409) unless operation&.lease_digest == digest
    if operation.response_status
      return forward(operation.response_status, operation.response_body, operation.response_content_type)
    end
    return render_error(:operation_pending, 503) unless operation.claim_dispatch

    begin
      SandboxLease.check_window!(claims)
    rescue SandboxLease::Invalid
      operation.finish_dispatch
      raise
    end

    result = runtime.create(compact, sandbox_id: sandbox_id)
    operation.finish_dispatch(result)
    forward(result.status, result.body, result.content_type)
  end

  def show
    result = runtime.show(@sandbox_id)
    forward(result.status, result.body, result.content_type)
  end

  def lifecycle
    action = request.path_parameters.fetch(:operation)
    SandboxLease.verify_lifecycle(@compact, configuration, action, @sandbox_id)
    result = runtime.lifecycle(action, @compact, sandbox_id: @sandbox_id)
    forward(result.status, result.body, result.content_type)
  end

  private

  def load_lease
    return render_error(:unsupported_media_type, 415) unless request.media_type == "application/json"

    raw = request.body.read(65_537)
    return render_error(:invalid_request, 400) unless raw && raw.bytesize <= 65_536

    body = JSON.parse(raw, allow_duplicate_key: false)
    return render_error(:invalid_request, 400) unless body.is_a?(Hash) && body.keys == ["lease"]

    @compact = body.fetch("lease")
  rescue JSON::ParserError
    render_error(:invalid_request, 400)
  end

  def load_sandbox
    @sandbox_id = request.path_parameters.fetch(:id)
    operation = SandboxOperation.find_by(sandbox_id: @sandbox_id)
    return render_error(:unknown_sandbox, 404) unless operation
    return render_error(:runtime_not_configured, 503) unless operation.runtime_id == configuration.runtime_id
  end

  def authenticate_broker
    response.headers["Cache-Control"] = "no-store"
    return if ActiveSupport::SecurityUtils.secure_compare(request.authorization.to_s, configuration.broker_authorization)

    response.headers["WWW-Authenticate"] = "Bearer"
    render_error(:unauthorized, 401)
  end

  def configuration
    Rails.application.config.x.provisioner
  end

  def runtime
    RuntimeClient.new(configuration)
  end

  def reserve(operation_id, sandbox_id, runtime_id, digest)
    SandboxOperation.create!(operation_id: operation_id, sandbox_id: sandbox_id, runtime_id: runtime_id, lease_digest: digest)
  rescue ActiveRecord::RecordNotUnique
    SandboxOperation.find_by(operation_id: operation_id, sandbox_id: sandbox_id, runtime_id: runtime_id)
  end

  def forward(status, body, content_type)
    self.status = status
    self.content_type = content_type
    self.response_body = body
  end

  def render_error(error, status)
    render json: {error: error}, status: status
  end
end
