require "json"

class Project < ActiveRecord::Base
  def self.record_resolved!(owner:, broker_id:, resolved:)
    record = find_or_initialize_by(owner: owner, broker_id: broker_id, name: resolved.name)
    record.assign_attributes(
      title: resolved.title,
      compartment: resolved.compartment,
      inference_policy: resolved.inference_policy,
      default_template: resolved.default_template,
      snapshot_template: resolved.snapshot_template,
      repositories_json: JSON.generate(resolved.repositories),
      setup_script: resolved.setup_script,
      resume_script: resolved.resume_script,
      source: resolved.source,
      policy_revision: resolved.policy_revision
    )
    record.save!
    record
  rescue ActiveRecord::RecordNotUnique
    record = find_by!(owner: owner, broker_id: broker_id, name: resolved.name)
    record.update!(
      title: resolved.title,
      compartment: resolved.compartment,
      inference_policy: resolved.inference_policy,
      default_template: resolved.default_template,
      snapshot_template: resolved.snapshot_template,
      repositories_json: JSON.generate(resolved.repositories),
      setup_script: resolved.setup_script,
      resume_script: resolved.resume_script,
      source: resolved.source,
      policy_revision: resolved.policy_revision
    )
    record
  end

  def repositories
    JSON.parse(repositories_json)
  end

  def as_api_json
    {
      "name" => name,
      "title" => title,
      "compartment" => compartment,
      "inference_policy" => inference_policy,
      "default_template" => default_template,
      "snapshot_template" => snapshot_template,
      "repositories" => repositories,
      "setup_script" => setup_script,
      "resume_script" => resume_script,
      "source" => source,
      "policy_revision" => policy_revision
    }
  end
end
