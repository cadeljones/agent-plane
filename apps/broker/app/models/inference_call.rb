require "openssl"

class InferenceCall < ActiveRecord::Base
  class Forbidden < StandardError; end
  class Exhausted < StandardError; end

  ROUTES = {"pi" => "chat/completions", "claude" => "messages"}.freeze
  PROOF = /\Av1\.(\d{1,12})\.([a-f0-9]{32})\.([a-f0-9]{64})\z/

  def self.active!(settings, harness_id, route, model_id, now)
    lease = HarnessLease.authorized(settings).find_by(harness_id: harness_id, status: "running")
    unless lease && lease.expires_at > now && ROUTES[lease.harness] == route &&
        lease.model_id == model_id && settings.inference.key?(route) &&
        lease.inference_digest == settings.inference.fetch(route).digest && lease.request_limit == settings.request_limit
      raise Forbidden
    end

    if settings.catalog
      begin
        settings.authorize_catalog_binding!(
          project: lease.project,
          compartment: lease.compartment,
          policy_revision: lease.policy_revision,
          repository: lease.repository,
          template: lease.template,
          harness: lease.harness,
          model_id: model_id
        )
      rescue LaunchAuthorization::Invalid, TemplateCatalog::SupersededRevision
        raise Forbidden
      end
    else
      raise Forbidden unless settings.models[lease.harness] == model_id
    end

    lease
  end

  def self.reservation(&block)
    transaction do
      with_connection(&:materialize_transactions)
      block.call(Time.now.to_i)
    end
  end

  def self.exchange!(settings, data)
    unless data.is_a?(Hash) && data.keys.sort == %w[harness_id model proof route] && data.values.all?(String) &&
        LaunchAuthorization::OPERATION_ID.match?(data["harness_id"])
      raise Forbidden
    end
    id, route, model, proof = data.values_at("harness_id", "route", "model", "proof")
    match = PROOF.match(proof)
    raise Forbidden unless match
    issued, nonce, signature = match.captures
    reservation do |now|
      lease = active!(settings, id, route, model, now)
      message = ["ap-model-request-v1", id, route, model, issued, nonce].join("\n")
      expected = OpenSSL::HMAC.hexdigest("SHA256", lease.token(settings, "model"), message)
      raise Forbidden unless issued.to_i.between?(now - 25, now + 2) && ActiveSupport::SecurityUtils.secure_compare(signature, expected)
      raise Forbidden if exists?(harness_id: id, nonce: nonce)
      number = where(session_id: lease.session_id).maximum(:number).to_i + 1
      raise Exhausted if number > settings.request_limit

      ticket = SecureRandom.hex(32)
      now = Time.now.to_i
      raise Forbidden if lease.expires_at <= now || issued.to_i < now - 25
      call = create!(session_id: lease.session_id, harness_id: id, nonce: nonce,
        gateway_digest: Digest::SHA256.hexdigest(settings.gateway_token),
        provider_digest: settings.inference.fetch(route).digest, ticket_digest: Digest::SHA256.hexdigest(ticket),
        route: route, model_id: model, number: number, expires_at: [now + 15, issued.to_i + 30, lease.expires_at].min)
      Rails.logger.info("inference authorized session_id=#{lease.session_id} harness_id=#{id} request=#{call.id}")
      {ticket: ticket, session_id: lease.session_id, request_number: number, request_limit: settings.request_limit}
    end
  rescue ActiveRecord::RecordNotUnique
    raise Forbidden
  end

  def self.consume!(settings, route, ticket, model)
    raise Forbidden unless ticket.is_a?(String) && /\A[a-f0-9]{64}\z/.match?(ticket)
    reservation do |now|
      call = find_by(ticket_digest: Digest::SHA256.hexdigest(ticket), gateway_digest: Digest::SHA256.hexdigest(settings.gateway_token),
        route: route, model_id: model, forwarded_at: nil)
      raise Forbidden unless call && call.expires_at > now && call.number <= settings.request_limit
      lease = active!(settings, call.harness_id, route, model, now)
      raise Forbidden unless call.provider_digest == settings.inference.fetch(route).digest
      sent = Time.now
      raise Forbidden if sent.to_i >= lease.expires_at || sent.to_i >= call.expires_at
      raise Forbidden unless where(id: call.id, forwarded_at: nil).update_all(forwarded_at: sent) == 1
      Rails.logger.info("inference forwarded session_id=#{call.session_id} request=#{call.id}")
      call
    end
  end
end
