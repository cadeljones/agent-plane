class AddSnapshotBuildToSandboxOperations < ActiveRecord::Migration[8.1]
  def change
    add_column :sandbox_operations, :snapshot_build, :boolean, default: false, null: false
  end
end
