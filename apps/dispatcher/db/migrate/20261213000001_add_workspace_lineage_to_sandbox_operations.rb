class AddWorkspaceLineageToSandboxOperations < ActiveRecord::Migration[8.1]
  def change
    add_column :sandbox_operations, :session_id, :string
    add_column :sandbox_operations, :resume_from, :string
  end
end
