class AddWorkspacePlacements < ActiveRecord::Migration[8.1]
  def up
    add_column :sandbox_leases, :session_id, :string
    add_column :sandbox_leases, :workspace_id, :string
    add_column :sandbox_leases, :resume_from, :string
    add_index :sandbox_leases, :session_id
    add_index :sandbox_leases, :resume_from
    remove_check_constraint :sandbox_leases, name: "sandbox_lease_status"
    add_check_constraint :sandbox_leases, <<~SQL, name: "sandbox_lease_status"
      (status = 'reserved' AND signed_lease IS NOT NULL) OR
      (status IN ('starting', 'running', 'expired', 'exited', 'suspended', 'archiving', 'archived') AND signed_lease IS NULL)
    SQL
  end
end
