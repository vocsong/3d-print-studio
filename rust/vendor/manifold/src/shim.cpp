#include "studio-manifold/src/shim.h"

#include <stdexcept>
#include <utility>

#include "studio-manifold/src/lib.rs.h"

namespace studio {

using manifold::Manifold;
using manifold::OpType;

Shape::Shape(Manifold finished) : solid(std::move(finished)) {
  // Asking for the status is what makes Manifold do the work.
  if (solid.Status() != Manifold::Error::NoError)
    throw std::runtime_error("not a closed solid");
}

bool Shape::is_empty() const { return solid.IsEmpty(); }
double Shape::volume() const { return solid.Volume(); }
size_t Shape::triangle_count() const { return solid.NumTri(); }

static std::unique_ptr<Shape> finish(Manifold solid) {
  return std::make_unique<Shape>(std::move(solid));
}

std::unique_ptr<Shape> from_mesh(rust::Slice<const float> vertices,
                                 rust::Slice<const uint32_t> triangles) {
  manifold::MeshGL mesh;
  mesh.numProp = 3;
  mesh.vertProperties.assign(vertices.begin(), vertices.end());
  mesh.triVerts.assign(triangles.begin(), triangles.end());
  return finish(Manifold(mesh));
}

Triangles to_mesh(const Shape& shape) {
  const manifold::MeshGL mesh = shape.solid.GetMeshGL();
  if (mesh.numProp != 3) throw std::runtime_error("unexpected corner data");
  Triangles out;
  out.corners.reserve(mesh.vertProperties.size());
  for (float value : mesh.vertProperties) out.corners.push_back(value);
  out.triangles.reserve(mesh.triVerts.size());
  for (uint32_t corner : mesh.triVerts) out.triangles.push_back(corner);
  return out;
}

std::unique_ptr<Shape> simplify(const Shape& shape, double tolerance) {
  return finish(shape.solid.Simplify(tolerance));
}

Halves split(const Shape& shape, double x, double y, double z, double offset) {
  auto halves = shape.solid.SplitByPlane({x, y, z}, offset);
  return {finish(std::move(halves.first)), finish(std::move(halves.second))};
}

Outlines slice(const Shape& shape, double height) {
  Outlines out;
  for (const auto& outline : shape.solid.Slice(height)) {
    for (const auto& point : outline) {
      out.points.push_back(point.x);
      out.points.push_back(point.y);
    }
    out.lengths.push_back(outline.size());
  }
  return out;
}

std::unique_ptr<Shape> cuboid(double x, double y, double z) {
  return finish(Manifold::Cube({x, y, z}));
}

std::unique_ptr<Shape> cylinder(double height, double radius, int32_t sides) {
  return finish(Manifold::Cylinder(height, radius, -1.0, sides));
}

std::unique_ptr<Shape> sphere(double radius, int32_t sides) {
  return finish(Manifold::Sphere(radius, sides));
}

std::unique_ptr<Shape> transform(const Shape& shape,
                                 rust::Slice<const double> columns) {
  if (columns.size() != 12) throw std::runtime_error("expected 12 numbers");
  manifold::mat3x4 matrix;
  for (int column = 0; column < 4; ++column)
    for (int row = 0; row < 3; ++row)
      matrix[column][row] = columns[3 * column + row];
  return finish(shape.solid.Transform(matrix));
}

void Batch::add(const Shape& shape) { solids.push_back(shape.solid); }
std::unique_ptr<Shape> Batch::join() const {
  return finish(Manifold::BatchBoolean(solids, OpType::Add));
}
std::unique_ptr<Shape> Batch::subtract() const {
  return finish(Manifold::BatchBoolean(solids, OpType::Subtract));
}
std::unique_ptr<Shape> Batch::intersect() const {
  return finish(Manifold::BatchBoolean(solids, OpType::Intersect));
}

std::unique_ptr<Batch> new_batch() { return std::make_unique<Batch>(); }

}  // namespace studio
