class AddWorkspaceSecondsToHostedPlacements < ActiveRecord::Migration[8.1]
  def change
    add_column :hosted_placements, :workspace_seconds, :integer
  end
end
