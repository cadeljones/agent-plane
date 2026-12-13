class PreviewsController < PlacementController
  def create
    claims = PreviewLease.verify(@compact, configuration)
    sandbox = SandboxOperation.find_by(sandbox_id: claims.fetch("sub"))
    return render_error(:unknown_sandbox, 404) unless sandbox
    return render_error(:runtime_not_configured, 503) unless sandbox.runtime_id == claims.fetch("aud")
    confirmed = configuration.nomad? ? [200, 202] : [200]
    return render_error(:sandbox_not_placed, 409) unless confirmed.include?(sandbox.response_status)

    PreviewLease.check_window!(claims)
    forward_result(runtime.connect_preview(@lease_body, preview_id: claims.fetch("jti")))
  end
end
