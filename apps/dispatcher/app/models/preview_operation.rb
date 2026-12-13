class PreviewOperation < ActiveRecord::Base
  class Conflict < StandardError; end

  belongs_to :sandbox_operation

  def self.reserve!(workspace, claims, token)
    digest = Digest::SHA256.hexdigest(token)
    record = find_or_create_by!(preview_id: claims.fetch("jti")) do |preview|
      now = Time.now.to_i
      raise OperatorJws::Invalid unless claims["iat"] <= now && now < claims["exp"]
      preview.assign_attributes(sandbox_operation: workspace, port: claims.fetch("port"), launch_digest: digest)
    end
    raise Conflict if record.revoked_at || record.launch_digest != digest || record.sandbox_operation_id != workspace.id
    record
  end

  def confirm!(result, duration, request_expiry)
    with_lock do
      raise Conflict if revoked_at || sandbox_operation.lock!.status != "running"
      expiry = result["expires_at"]
      expected = {"preview_id" => preview_id, "sandbox_id" => sandbox_operation.sandbox_id,
        "port" => port, "audience" => "operator", "expires_at" => expiry, "status" => "connected"}
      now = Time.now.to_i
      unless result.eql?(expected) && expiry.is_a?(Integer) && expiry.between?(now + 1, [now + 2, request_expiry - 1].min + duration) &&
          (!expires_at || expires_at == expiry)
        raise BrokerClient::Unconfirmed
      end
      update!(expires_at: expiry)
      expected
    end
  end

  def confirm_revoked!(result)
    raise BrokerClient::Unconfirmed unless result == {"preview_id" => preview_id, "status" => "revoked"}
    with_lock { update!(revoked_at: Time.now) unless revoked_at }
    result
  end
end
