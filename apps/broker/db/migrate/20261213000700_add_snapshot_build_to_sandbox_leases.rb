class AddSnapshotBuildToSandboxLeases < ActiveRecord::Migration[8.1]
  def change
    add_column :sandbox_leases, :snapshot_build, :boolean, default: false, null: false
  end
end
