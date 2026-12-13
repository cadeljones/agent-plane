class RecordPlacementEvidence < ActiveRecord::Migration[8.1]
  def change
    add_column :sandbox_leases, :confirmed_at, :datetime
    add_column :sandbox_leases, :absent_at, :datetime
    add_column :sandbox_leases, :workspace_ready, :boolean
    reversible do |dir|
      dir.up do
        execute "UPDATE sandbox_leases SET confirmed_at = updated_at WHERE status <> 'reserved'"
      end
    end
  end
end
