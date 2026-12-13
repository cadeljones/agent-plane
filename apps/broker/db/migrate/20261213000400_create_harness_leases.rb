class CreateHarnessLeases < ActiveRecord::Migration[8.1]
  def change
    create_table :harness_leases do |t|
      t.string :operation_id, null: false, index: {unique: true}
      t.string :harness_id, null: false, index: {unique: true}
      t.string :session_id, null: false, index: true
      t.string :sandbox_id
      t.string :launch_digest, null: false
      t.string :project, null: false
      t.string :compartment, null: false
      t.string :repository, null: false
      t.string :policy_revision, null: false
      t.string :runtime_id, null: false
      t.string :provisioner_url, null: false
      t.string :harness, null: false
      t.string :interface, null: false
      t.string :model_id, null: false
      t.string :status, null: false
      t.integer :cpus, null: false
      t.integer :memory_mib, null: false
      t.integer :expires_at, null: false, index: true
      t.text :signed_lease
      t.timestamps
    end
    add_check_constraint :harness_leases, <<~SQL, name: "harness_lease_status"
      (status = 'reserved' AND signed_lease IS NOT NULL) OR
      (status IN ('starting', 'running', 'stopping', 'suspended', 'exited', 'expired') AND signed_lease IS NULL)
    SQL
  end
end
