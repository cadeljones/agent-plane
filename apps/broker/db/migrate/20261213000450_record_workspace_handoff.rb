class RecordWorkspaceHandoff < ActiveRecord::Migration[8.1]
  def change
    add_column :sandbox_leases, :bound_harness_id, :string
  end
end
