class CreateProjects < ActiveRecord::Migration[8.1]
  def change
    create_table :projects do |t|
      t.string :owner, null: false
      t.string :broker_id, null: false
      t.string :name, null: false
      t.string :title
      t.string :compartment, null: false
      t.string :inference_policy, null: false
      t.string :default_template, null: false
      t.string :snapshot_template
      t.text :repositories_json, null: false, default: "[]"
      t.text :setup_script
      t.text :resume_script
      t.string :source, null: false
      t.string :policy_revision, null: false
      t.timestamps
    end

    add_index :projects, %i[owner broker_id name], unique: true
    add_index :projects, %i[owner broker_id compartment]
    add_check_constraint :projects, "source IN ('declared', 'rule')", name: "projects_source_allowed"
  end
end
