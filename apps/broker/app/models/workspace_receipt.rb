class WorkspaceReceipt < ActiveRecord::Base
  def self.resolve(digest, issued)
    where("expires_at < ?", Time.now.to_i).delete_all
    receipt = find_by(proof_digest: digest)
    return SandboxLease.find(receipt.operation_id) if receipt

    lease = yield
    create!(proof_digest: digest, operation_id: lease.operation_id, expires_at: issued + 25)
    lease
  end
end
