class CreateSandboxLeases < ActiveRecord::Migration[8.1]
  def change
    create_table :sandbox_leases, id: false do |t|
      t.string :operation_id, primary_key: true, null: false
      t.string :sandbox_id, null: false
      t.string :launch_digest, null: false
      t.string :project, null: false
      t.string :compartment, null: false
      t.string :policy_revision, null: false
      t.string :repository, null: false
      t.string :runtime_id, null: false
      t.string :provisioner_url, null: false
      t.string :status, null: false
      t.integer :cpus, null: false
      t.integer :memory_mib, null: false
      t.integer :expires_at, null: false
      t.text :signed_lease
      t.timestamps
    end

    add_index :sandbox_leases, :sandbox_id, unique: true
    add_index :sandbox_leases, :expires_at
    add_check_constraint :sandbox_leases, "cpus BETWEEN 1 AND 4 AND memory_mib BETWEEN 256 AND 4096", name: "sandbox_lease_resource_bounds"
    add_check_constraint :sandbox_leases, "(status = 'reserved' AND signed_lease IS NOT NULL) OR (status IN ('running', 'exited', 'expired') AND signed_lease IS NULL)", name: "sandbox_lease_status"
  end
end
