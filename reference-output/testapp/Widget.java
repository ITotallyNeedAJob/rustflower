package testapp;

import java.util.List;

public record Widget<T extends Number>(String name, List<T> values, T head) {
}
